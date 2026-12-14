package dev.istmo.plugins.filepicker

import android.content.ContentResolver
import android.content.Context
import android.content.Intent
import android.net.Uri
import android.os.Build
import android.provider.DocumentsContract
import android.provider.OpenableColumns
import androidx.activity.ComponentActivity
import androidx.activity.result.ActivityResult
import androidx.activity.result.ActivityResultLauncher
import androidx.activity.result.contract.ActivityResultContracts
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleEventObserver
import dev.istmo.runtime.BackendException
import dev.istmo.runtime.HandleReleaser
import dev.istmo.runtime.IstmoRuntime
import dev.istmo.runtime.NativeHandleId
import java.io.FileNotFoundException
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicReference
import kotlin.coroutines.resume
import kotlinx.coroutines.CancellableContinuation
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.suspendCancellableCoroutine
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext

/**
 * Reference SAF backend for `istmo.file_picker`.
 *
 * `ActivityResultLauncher`s must be registered before the host `Activity`
 * reaches `STARTED`, so this class *must* be constructed inside
 * `Activity.onCreate` and held for the activity's lifetime. The
 * generated `IstmoPluginRegistry` does exactly that (`istmo.toml` sets
 * `android_backend_arg = "activity"`) when `registerAll` runs from
 * `onCreate`. Registering by hand looks the same:
 *
 * ```kotlin
 * override fun onCreate(savedInstanceState: Bundle?) {
 *     super.onCreate(savedInstanceState)
 *     val backend = FilePickerBackendImpl(this)
 *     val dispatcher = FilePickerDispatcher(backend, FilePickerCodecsImpl())
 *     IstmoRuntime.registerHandler(FilePickerDispatcher.PLUGIN_ID, dispatcher)
 * }
 * ```
 *
 * The dispatcher forwards `releaseNativeHandle` calls to this backend
 * (which implements `HandleReleaser`) so URI permissions drop
 * deterministically when the Rust side lets the handle go.
 *
 * # Activity recreation
 *
 * The launchers belong to the activity that constructed the backend. If
 * that activity is destroyed while a picker is open (e.g. a
 * configuration change without `android:configChanges`), its result can
 * no longer reach this instance: the pending call fails with
 * `FilePickerError.Backend` instead of hanging, and the caller retries
 * against the backend registered by the new activity.
 *
 * # Persisted grants
 *
 * Every access mode this backend persists is recorded in its own
 * `SharedPreferences`, and only recorded modes are ever released.
 * Handles never outlive the process, so grants recorded by a previous
 * process are orphans and are released when the next backend is
 * constructed. A mode the app already held as a persisted grant when
 * the pick arrived is not recorded, so grants the app persisted through
 * other code are never touched. The platform keeps one grant per URI and
 * app, though: if the app persists a URI itself *after* this backend
 * did, the two share that grant and it goes away when the last handle
 * is released (or at the next start) — the app must take it again.
 *
 * # Folders
 *
 * `pick_folder` launches `ACTION_OPEN_DOCUMENT_TREE`, which picks one
 * folder, and persists the tree grant like a file grant. Children are
 * listed through `DocumentsContract` and addressed with
 * `buildDocumentUriUsingTree`; their handles count against the tree's
 * grant, so it stays until the last handle of the folder or of anything
 * listed from it drops. `bookmark_folder` takes the tree out of the grant
 * log: the grant then outlives every handle and the process, and
 * `restore_folder` reopens the folder from its document URI after a
 * restart. `forget_folder` puts the tree back in the log (released with
 * its last live handle) or releases it right away when none is live.
 *
 * # Changing folders
 *
 * A tree is `content://`, so Rust's `std::fs` cannot touch it: create,
 * rename, move, copy and delete go through `DocumentsContract` here,
 * after checking the document's `FLAG_SUPPORTS_*` /
 * `FLAG_DIR_SUPPORTS_CREATE` so a provider that cannot do it fails with
 * `UnsupportedOperation` up front. Providers pick a free name on
 * collisions themselves; the name reported back is read from the result.
 * Results are addressed through the *target* folder's tree, whose grant
 * covers them, and a renamed or moved item's handle is pointed at its
 * new document. Moving needs the item's parent document, so only items
 * listed from or created in a folder can move; copy and move stay within
 * one provider and need API 24.
 */
class FilePickerBackendImpl(
    private val activity: ComponentActivity,
) : FilePickerBackend, HandleReleaser {

    private val resolver: ContentResolver = activity.contentResolver
    private val grantLog = activity.applicationContext
        .getSharedPreferences(GRANT_PREFS, Context.MODE_PRIVATE)

    /** Serialises picker launches — SAF only tolerates one modal at a time. */
    private val launchMutex = Mutex()
    private val pending = AtomicReference<CancellableContinuation<ActivityResult>?>(null)

    private val openDocumentLauncher: ActivityResultLauncher<Intent> =
        activity.registerForActivityResult(
            ActivityResultContracts.StartActivityForResult()
        ) { result -> resumePending(result) }

    private val createDocumentLauncher: ActivityResultLauncher<Intent> =
        activity.registerForActivityResult(
            ActivityResultContracts.StartActivityForResult()
        ) { result -> resumePending(result) }

    init {
        if (reconciled.compareAndSet(false, true)) releaseOrphanedGrants()
        activity.lifecycle.addObserver(LifecycleEventObserver { _, event ->
            if (event == Lifecycle.Event.ON_DESTROY) {
                pending.getAndSet(null)?.resumeWith(
                    Result.failure(
                        BackendException(
                            FilePickerError.Backend("host activity destroyed while the picker was open"),
                        ),
                    ),
                )
            }
        })
    }

    // ------------------------------------------------------------- FilePicker impl

    override suspend fun pick_file(config: PickConfig): PickedFile? {
        val intent = buildOpenIntent(config, multi = false)
        val result = launch(openDocumentLauncher, intent)
        val data = result.data ?: return null
        val uri = data.data ?: return null
        return registerAndDescribe(uri, grantedFlags(data))
    }

    override suspend fun pick_files(config: PickConfig): List<PickedFile> {
        val intent = buildOpenIntent(config, multi = config.allowMultiple)
        val result = launch(openDocumentLauncher, intent)
        val data = result.data ?: return emptyList()
        val flags = grantedFlags(data)
        val clip = data.clipData
        val uris: List<Uri> = if (clip != null) {
            List(clip.itemCount) { clip.getItemAt(it).uri }
        } else {
            listOfNotNull(data.data)
        }
        return uris.map { uri -> registerAndDescribe(uri, flags) }
    }

    override suspend fun save_file(config: SaveConfig): PickedFile? {
        val intent = Intent(Intent.ACTION_CREATE_DOCUMENT).apply {
            addCategory(Intent.CATEGORY_OPENABLE)
            type = config.mimeType ?: "application/octet-stream"
            config.suggestedName?.let { putExtra(Intent.EXTRA_TITLE, it) }
        }
        val result = launch(createDocumentLauncher, intent)
        val data = result.data ?: return null
        val uri = data.data ?: return null
        return registerAndDescribe(uri, grantedFlags(data))
    }

    override suspend fun open_read(file: NativeHandleId): RawFileHandle {
        val uri = heldFile(file).uri
        val pfd = openDescriptor(uri, "r")
            ?: throw BackendException(FilePickerError.Io("openFileDescriptor returned null for $uri"))
        return RawFileHandle(pfd.detachFd().toLong())
    }

    override suspend fun open_write(file: NativeHandleId): RawFileHandle {
        val uri = heldFile(file).uri
        val pfd = openDescriptor(uri, "wt")
            ?: throw BackendException(FilePickerError.Io("openFileDescriptor returned null for $uri"))
        return RawFileHandle(pfd.detachFd().toLong())
    }

    // A content provider (a cloud document) may take seconds to open, and a
    // call from Rust starts this backend on the Rust caller's thread.
    private suspend fun openDescriptor(uri: Uri, mode: String) =
        withContext(Dispatchers.IO) { resolver.openFileDescriptor(uri, mode) }

    override suspend fun path(file: NativeHandleId): String? {
        // SAF `content://` URIs (files and trees alike) are not filesystem
        // paths since API 29. Return null to force callers into
        // `PickedFileReader` / a cache copy fallback when a real path is
        // required.
        if (!files.containsKey(file)) throw BackendException(FilePickerError.NotFound("handle $file"))
        return null
    }

    override suspend fun pick_folder(config: FolderPickConfig): PickedFolder? {
        // The tree picker has no title, and its starting folder
        // (`EXTRA_INITIAL_URI`, API 26+) must be a document URI, which a
        // path or `file://` hint is not.
        val result = launch(openDocumentLauncher, Intent(Intent.ACTION_OPEN_DOCUMENT_TREE))
        val data = result.data ?: return null
        val tree = data.data ?: return null
        val document = DocumentsContract.buildDocumentUriUsingTree(
            tree,
            DocumentsContract.getTreeDocumentId(tree),
        )
        val name = withContext(Dispatchers.IO) { folderName(document) }
        retain(tree, grantedFlags(data))
        return PickedFolder(displayName = name, handle = allocHandle(Held.Folder(tree, document)))
    }

    override suspend fun pick_folders(config: FolderPickConfig): List<PickedFolder> =
        // `ACTION_OPEN_DOCUMENT_TREE` picks exactly one folder.
        listOfNotNull(pick_folder(config))

    override suspend fun list_files(folder: NativeHandleId): List<PickedFile> {
        val held = heldFolder(folder)
        return children(held).filter { !it.isFolder }.map { child ->
            retain(held.tree, 0)
            val uri = DocumentsContract.buildDocumentUriUsingTree(held.tree, child.documentId)
            PickedFile(
                displayName = child.name,
                mimeType = child.mimeType,
                size = child.size?.toULong(),
                handle = allocHandle(Held.File(uri, grant = held.tree, parent = held.document)),
            )
        }
    }

    override suspend fun list_folders(folder: NativeHandleId): List<PickedFolder> {
        val held = heldFolder(folder)
        return children(held).filter { it.isFolder }.map { child ->
            retain(held.tree, 0)
            val document = DocumentsContract.buildDocumentUriUsingTree(held.tree, child.documentId)
            PickedFolder(
                displayName = child.name,
                handle = allocHandle(Held.Folder(held.tree, document, parent = held.document)),
            )
        }
    }

    override suspend fun bookmark_folder(folder: NativeHandleId): FolderBookmark {
        val held = heldFolder(folder)
        synchronized(uriRefs) {
            if (persistedFlags(held.tree) == 0) {
                throw BackendException(
                    FilePickerError.PermissionDenied("${held.tree} does not allow a persisted grant"),
                )
            }
            // The app owns the grant from now on: never released by a
            // handle drop or by the next start's reconciliation.
            grantLog.edit().remove(held.tree.toString()).commit()
        }
        return FolderBookmark(held.document.toString().toByteArray(Charsets.UTF_8))
    }

    override suspend fun restore_folder(bookmark: FolderBookmark): PickedFolder {
        val (tree, document) = bookmarkedTree(bookmark)
        if (persistedFlags(tree) == 0) {
            throw BackendException(FilePickerError.PermissionDenied("no persisted grant for $tree"))
        }
        val name = withContext(Dispatchers.IO) { folderName(document) }
        retain(tree, 0)
        return PickedFolder(displayName = name, handle = allocHandle(Held.Folder(tree, document)))
    }

    override suspend fun forget_folder(bookmark: FolderBookmark) {
        val (tree, _) = bookmarkedTree(bookmark)
        synchronized(uriRefs) {
            val flags = persistedFlags(tree)
            if (flags == 0) return
            if ((uriRefs[tree] ?: 0) > 0) {
                // Live handles still read through the grant: hand it back
                // to the log, released with the last of them.
                val key = tree.toString()
                grantLog.edit().putInt(key, grantLog.getInt(key, 0) or flags).commit()
            } else {
                try {
                    resolver.releasePersistableUriPermission(tree, flags)
                } catch (_: SecurityException) {
                    // Already dropped by the system.
                }
            }
        }
    }

    override suspend fun create_file(folder: NativeHandleId, name: String, mime_type: String?): PickedFile {
        val held = heldFolder(folder)
        checkName(name)
        val (uri, described) = withContext(Dispatchers.IO) {
            requireFlags(held.document, DocumentsContract.Document.FLAG_DIR_SUPPORTS_CREATE, "creating entries")
            val uri = provider("create $name in ${held.document}") {
                DocumentsContract.createDocument(resolver, held.document, mime_type ?: DEFAULT_MIME, name)
            }
            uri to describe(uri)
        }
        val (displayName, size, mime) = described
        retain(held.tree, 0)
        val handle = allocHandle(Held.File(uri, grant = held.tree, parent = held.document))
        return PickedFile(displayName = displayName, mimeType = mime, size = size?.toULong(), handle = handle)
    }

    override suspend fun create_folder(parent: NativeHandleId, name: String): PickedFolder {
        val held = heldFolder(parent)
        checkName(name)
        val (document, displayName) = withContext(Dispatchers.IO) {
            requireFlags(held.document, DocumentsContract.Document.FLAG_DIR_SUPPORTS_CREATE, "creating entries")
            val document = provider("create folder $name in ${held.document}") {
                DocumentsContract.createDocument(
                    resolver,
                    held.document,
                    DocumentsContract.Document.MIME_TYPE_DIR,
                    name,
                )
            }
            document to folderName(document)
        }
        retain(held.tree, 0)
        return PickedFolder(
            displayName = displayName,
            handle = allocHandle(Held.Folder(held.tree, document, parent = held.document)),
        )
    }

    override suspend fun rename(item: NativeHandleId, name: String): String {
        val held = heldAny(item)
        checkName(name)
        val (document, displayName) = withContext(Dispatchers.IO) {
            requireFlags(held.document, DocumentsContract.Document.FLAG_SUPPORTS_RENAME, "renaming")
            // The provider may give the document a new id: the old URI is
            // then gone and only the returned one names it.
            val document = provider("rename ${held.document}") {
                DocumentsContract.renameDocument(resolver, held.document, name)
            }
            document to folderName(document)
        }
        rebind(item, held, held.at(document, held.grant, held.parent))
        return displayName
    }

    override suspend fun move_to(item: NativeHandleId, folder: NativeHandleId): String {
        val held = heldAny(item)
        val target = heldFolder(folder)
        val parent = held.parent ?: throw BackendException(
            FilePickerError.UnsupportedOperation(
                "${held.document} has no known parent: only entries listed from or created in a folder can move",
            ),
        )
        requireTransfer(held, target, "move")
        val (document, displayName) = withContext(Dispatchers.IO) {
            requireFlags(held.document, DocumentsContract.Document.FLAG_SUPPORTS_MOVE, "moving")
            val moved = provider("move ${held.document} to ${target.document}") {
                DocumentsContract.moveDocument(resolver, held.document, parent, target.document)
            }
            val document = inTree(target, moved)
            document to folderName(document)
        }
        rebind(item, held, held.at(document, target.tree, target.document))
        return displayName
    }

    override suspend fun copy_file(file: NativeHandleId, folder: NativeHandleId): PickedFile {
        val held = heldFile(file)
        val target = heldFolder(folder)
        val (uri, described) = withContext(Dispatchers.IO) {
            val uri = copyInto(held, target)
            uri to describe(uri)
        }
        val (displayName, size, mime) = described
        retain(target.tree, 0)
        val handle = allocHandle(Held.File(uri, grant = target.tree, parent = target.document))
        return PickedFile(displayName = displayName, mimeType = mime, size = size?.toULong(), handle = handle)
    }

    override suspend fun copy_folder(source: NativeHandleId, folder: NativeHandleId): PickedFolder {
        val held = heldFolder(source)
        val target = heldFolder(folder)
        val (document, displayName) = withContext(Dispatchers.IO) {
            val document = copyInto(held, target)
            document to folderName(document)
        }
        retain(target.tree, 0)
        return PickedFolder(
            displayName = displayName,
            handle = allocHandle(Held.Folder(target.tree, document, parent = target.document)),
        )
    }

    override suspend fun delete(item: NativeHandleId) {
        val held = heldAny(item)
        withContext(Dispatchers.IO) {
            requireFlags(held.document, DocumentsContract.Document.FLAG_SUPPORTS_DELETE, "deleting")
            val deleted = provider("delete ${held.document}") {
                DocumentsContract.deleteDocument(resolver, held.document)
            }
            if (!deleted) throw BackendException(FilePickerError.Io("provider did not delete ${held.document}"))
        }
    }

    // ------------------------------------------------------------- HandleReleaser

    override fun releaseNativeHandle(handleId: Long) {
        val held = files.remove(handleId) ?: return
        IstmoRuntime.forgetHandle(handleId)
        val grant = held.grant
        // The grant changes under the same lock as the count: otherwise a
        // concurrent pick of this URI could take its grant just before a
        // late release from the previous last handle drops it.
        synchronized(uriRefs) {
            val left = (uriRefs[grant] ?: 1) - 1
            if (left <= 0) {
                uriRefs.remove(grant)
                releaseGrant(grant)
            } else {
                uriRefs[grant] = left
            }
        }
    }

    // ------------------------------------------------------------- helpers

    private fun buildOpenIntent(config: PickConfig, multi: Boolean): Intent {
        val mimes = config.filter.mimeTypes.ifEmpty { listOf("*/*") }
        return Intent(Intent.ACTION_OPEN_DOCUMENT).apply {
            addCategory(Intent.CATEGORY_OPENABLE)
            type = mimes.first()
            if (mimes.size > 1) {
                putExtra(Intent.EXTRA_MIME_TYPES, mimes.toTypedArray())
            }
            if (multi) putExtra(Intent.EXTRA_ALLOW_MULTIPLE, true)
        }
    }

    private suspend fun launch(
        launcher: ActivityResultLauncher<Intent>,
        intent: Intent,
    ): ActivityResult = launchMutex.withLock {
        suspendCancellableCoroutine { cont ->
            pending.set(cont)
            // The Rust caller dropped its future: forget the continuation
            // so a late result is ignored. The system picker itself
            // cannot be dismissed programmatically.
            cont.invokeOnCancellation { pending.compareAndSet(cont, null) }
            try {
                launcher.launch(intent)
            } catch (t: Throwable) {
                if (pending.compareAndSet(cont, null)) {
                    cont.resumeWith(
                        Result.failure(BackendException(FilePickerError.Backend(t.message ?: "launch failed"))),
                    )
                }
            }
        }
    }

    private fun resumePending(result: ActivityResult) {
        val cont = pending.getAndSet(null) ?: return
        if (cont.isActive) cont.resume(result)
    }

    /** Read / write grants the provider actually handed out with the result. */
    private fun grantedFlags(data: Intent): Int {
        val flags = data.flags and
            (Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_GRANT_WRITE_URI_PERMISSION)
        return if (flags == 0) Intent.FLAG_GRANT_READ_URI_PERMISSION else flags
    }

    private fun registerAndDescribe(uri: Uri, flags: Int): PickedFile {
        retain(uri, flags)
        val id = allocHandle(Held.File(uri, grant = uri))
        val (name, size, mime) = describe(uri)
        return PickedFile(displayName = name, mimeType = mime, size = size?.toULong(), handle = id)
    }

    /**
     * Count one more handle against `grant`, and persist `flags` on it
     * (none when `flags` is 0: a listed child or a restored bookmark
     * rides on a grant already held).
     */
    private fun retain(grant: Uri, flags: Int) {
        synchronized(uriRefs) {
            uriRefs[grant] = (uriRefs[grant] ?: 0) + 1
            // Not only on the first handle: a later pick of a held URI
            // may come with write access the first one lacked.
            if (flags != 0) takeGrant(grant, flags)
        }
    }

    private fun allocHandle(held: Held): NativeHandleId {
        val id = IstmoRuntime.allocHandleId(PLUGIN_ID)
        files[id] = held
        return id
    }

    private fun heldFile(id: NativeHandleId): Held.File =
        when (val held = files[id]) {
            is Held.File -> held
            is Held.Folder -> throw BackendException(
                FilePickerError.UnsupportedOperation("handle $id is a folder, not a file"),
            )
            null -> throw BackendException(FilePickerError.NotFound("handle $id"))
        }

    private fun heldFolder(id: NativeHandleId): Held.Folder =
        when (val held = files[id]) {
            is Held.Folder -> held
            is Held.File -> throw BackendException(
                FilePickerError.UnsupportedOperation("handle $id is a file, not a folder"),
            )
            null -> throw BackendException(FilePickerError.NotFound("handle $id"))
        }

    private fun heldAny(id: NativeHandleId): Held =
        files[id] ?: throw BackendException(FilePickerError.NotFound("handle $id"))

    /**
     * Point handle `id` from `old` to `new`, moving its count to `new`'s
     * grant. A handle released meanwhile stays released: `replace` only
     * succeeds while `old` is still the live entry.
     */
    private fun rebind(id: NativeHandleId, old: Held, new: Held) {
        synchronized(uriRefs) {
            if (!files.replace(id, old, new) || old.grant == new.grant) return
            uriRefs[new.grant] = (uriRefs[new.grant] ?: 0) + 1
            val left = (uriRefs[old.grant] ?: 1) - 1
            if (left <= 0) {
                uriRefs.remove(old.grant)
                releaseGrant(old.grant)
            } else {
                uriRefs[old.grant] = left
            }
        }
    }

    /** `name` must be one path component, the rule every backend applies. */
    private fun checkName(name: String) {
        if (name.isEmpty() || name == "." || name == ".." || name.contains('/') || name.contains('\u0000')) {
            throw BackendException(FilePickerError.InvalidName(name))
        }
    }

    /**
     * Fail with `UnsupportedOperation` unless `document` advertises every
     * bit of `flags` in `COLUMN_FLAGS`.
     */
    private fun requireFlags(document: Uri, flags: Int, what: String) {
        val cursor = queryDocument(document, arrayOf(DocumentsContract.Document.COLUMN_FLAGS))
            ?: throw BackendException(FilePickerError.Io("query returned null for $document"))
        val advertised = cursor.use {
            if (!it.moveToFirst()) throw BackendException(FilePickerError.NotFound("$document"))
            if (it.isNull(0)) 0 else it.getInt(0)
        }
        if ((advertised and flags) != flags) {
            throw BackendException(FilePickerError.UnsupportedOperation("$document does not support $what"))
        }
    }

    /** Copy and move: API 24+, one provider, never a folder into itself. */
    private fun requireTransfer(source: Held, target: Held.Folder, what: String) {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.N) {
            throw BackendException(FilePickerError.UnsupportedOperation("$what needs Android 7.0 (API 24)"))
        }
        if (source.document.authority != target.document.authority) {
            throw BackendException(
                FilePickerError.UnsupportedOperation("$what only works within one document provider"),
            )
        }
    }

    private fun copyInto(source: Held, target: Held.Folder): Uri {
        requireTransfer(source, target, "copy")
        requireFlags(source.document, DocumentsContract.Document.FLAG_SUPPORTS_COPY, "copying")
        val copied = provider("copy ${source.document} to ${target.document}") {
            DocumentsContract.copyDocument(resolver, source.document, target.document)
        }
        return inTree(target, copied)
    }

    /**
     * `document` addressed through `folder`'s tree: the framework builds
     * a copy / move result on the *source* URI's tree, whose grant may not
     * cover the target.
     */
    private fun inTree(folder: Held.Folder, document: Uri): Uri =
        DocumentsContract.buildDocumentUriUsingTree(folder.tree, DocumentsContract.getDocumentId(document))

    /**
     * Run a `DocumentsContract` call with the provider's refusals typed.
     * Apps targeting API 26+ get the provider's runtime exceptions
     * rethrown; other failures come back as `null`.
     */
    private fun <T : Any> provider(what: String, call: () -> T?): T {
        val result = try {
            call()
        } catch (e: SecurityException) {
            throw BackendException(FilePickerError.PermissionDenied("$what: ${e.message}"))
        } catch (e: FileNotFoundException) {
            throw BackendException(FilePickerError.NotFound("$what: ${e.message}"))
        } catch (e: UnsupportedOperationException) {
            throw BackendException(FilePickerError.UnsupportedOperation("$what: ${e.message}"))
        } catch (e: IllegalArgumentException) {
            throw BackendException(FilePickerError.NotFound("$what: ${e.message}"))
        } catch (e: IllegalStateException) {
            throw BackendException(FilePickerError.Backend("$what: ${e.message}"))
        }
        return result ?: throw BackendException(FilePickerError.Io("$what: the provider refused"))
    }

    /** Tree and folder document a bookmark names (the document URI, UTF-8). */
    private fun bookmarkedTree(bookmark: FolderBookmark): Pair<Uri, Uri> {
        val document = Uri.parse(String(bookmark.bytes, Charsets.UTF_8))
        val authority = document.authority
        val treeId = try {
            DocumentsContract.getTreeDocumentId(document)
        } catch (_: IllegalArgumentException) {
            null
        }
        if (authority == null || treeId == null) {
            throw BackendException(FilePickerError.NotFound("not a folder bookmark"))
        }
        return DocumentsContract.buildTreeDocumentUri(authority, treeId) to document
    }

    private class Child(
        val documentId: String,
        val name: String,
        val mimeType: String?,
        val size: Long?,
    ) {
        val isFolder: Boolean get() = mimeType == DocumentsContract.Document.MIME_TYPE_DIR
    }

    /** Direct children of `folder`, sorted by name. */
    private suspend fun children(folder: Held.Folder): List<Child> = withContext(Dispatchers.IO) {
        val uri = DocumentsContract.buildChildDocumentsUriUsingTree(
            folder.tree,
            DocumentsContract.getDocumentId(folder.document),
        )
        val columns = arrayOf(
            DocumentsContract.Document.COLUMN_DOCUMENT_ID,
            DocumentsContract.Document.COLUMN_DISPLAY_NAME,
            DocumentsContract.Document.COLUMN_MIME_TYPE,
            DocumentsContract.Document.COLUMN_SIZE,
        )
        val cursor = queryDocument(uri, columns)
            ?: throw BackendException(FilePickerError.Io("query returned null for $uri"))
        val out = ArrayList<Child>()
        cursor.use {
            while (it.moveToNext()) {
                val id = it.getString(0)
                if (id != null) {
                    out += Child(
                        documentId = id,
                        name = it.getString(1) ?: id,
                        mimeType = it.getString(2),
                        size = if (it.isNull(3)) null else it.getLong(3),
                    )
                }
            }
        }
        out.sortedBy { it.name }
    }

    /** Display name of a document (folder or not); `NotFound` when it is gone. */
    private fun folderName(document: Uri): String {
        val cursor = queryDocument(document, arrayOf(DocumentsContract.Document.COLUMN_DISPLAY_NAME))
        cursor?.use {
            if (it.moveToFirst()) return it.getString(0) ?: DocumentsContract.getDocumentId(document)
        }
        throw BackendException(FilePickerError.NotFound("$document"))
    }

    /**
     * `ContentResolver.query` with the provider's failures typed: a revoked
     * grant throws `SecurityException`, a deleted document usually an
     * `IllegalArgumentException` (wrapping `FileNotFoundException`).
     */
    private fun queryDocument(uri: Uri, columns: Array<String>) =
        try {
            resolver.query(uri, columns, null, null, null)
        } catch (e: SecurityException) {
            throw BackendException(FilePickerError.PermissionDenied(e.message ?: "$uri"))
        } catch (e: IllegalArgumentException) {
            throw BackendException(FilePickerError.NotFound(e.message ?: "$uri"))
        }

    // The log is written synchronously (`commit`) *before* a grant is
    // taken and cleared only *after* it is released, so a process killed
    // in between leaves at worst a logged grant that is already gone —
    // which the next process's reconciliation just forgets — never a
    // persisted grant nothing records.
    //
    // Only the access modes this backend adds are logged: a mode already
    // persisted when the pick arrives (by the app's own code, or by an
    // earlier handle of this URI) is left out, so releasing the log never
    // drops a grant istmo did not take.
    private fun takeGrant(uri: Uri, flags: Int) {
        val key = uri.toString()
        val logged = grantLog.getInt(key, 0)
        val added = flags and persistedFlags(uri).inv()
        if (added == 0) return
        grantLog.edit().putInt(key, logged or added).commit()
        try {
            resolver.takePersistableUriPermission(uri, added)
        } catch (_: SecurityException) {
            // Some providers (e.g. transient in-memory ones) do not
            // support persistence; the URI still works for the current
            // process, so keep going.
            if (logged == 0) {
                grantLog.edit().remove(key).commit()
            } else {
                grantLog.edit().putInt(key, logged).commit()
            }
        }
    }

    /** Access modes of `uri` the app currently holds as persisted grants. */
    private fun persistedFlags(uri: Uri): Int {
        var flags = 0
        for (permission in resolver.persistedUriPermissions) {
            if (permission.uri != uri) continue
            if (permission.isReadPermission) flags = flags or Intent.FLAG_GRANT_READ_URI_PERMISSION
            if (permission.isWritePermission) flags = flags or Intent.FLAG_GRANT_WRITE_URI_PERMISSION
        }
        return flags
    }

    private fun releaseGrant(uri: Uri) {
        val flags = grantLog.getInt(uri.toString(), 0)
        if (flags != 0) {
            try {
                resolver.releasePersistableUriPermission(uri, flags)
            } catch (_: SecurityException) {
                // Permission may already have been dropped by the system.
            }
        }
        grantLog.edit().remove(uri.toString()).commit()
    }

    private fun releaseOrphanedGrants() {
        val recorded = grantLog.all.keys.toList()
        if (recorded.isEmpty()) return
        val persisted = resolver.persistedUriPermissions.map { it.uri.toString() }.toSet()
        for (key in recorded) {
            if (key in persisted) {
                releaseGrant(Uri.parse(key))
            } else {
                grantLog.edit().remove(key).commit()
            }
        }
    }

    private fun describe(uri: Uri): Triple<String, Long?, String?> {
        val mime = resolver.getType(uri)
        var name: String = uri.lastPathSegment ?: ""
        var size: Long? = null
        resolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME, OpenableColumns.SIZE), null, null, null)
            ?.use { cursor ->
                if (cursor.moveToFirst()) {
                    val nameIdx = cursor.getColumnIndex(OpenableColumns.DISPLAY_NAME)
                    if (nameIdx >= 0 && !cursor.isNull(nameIdx)) name = cursor.getString(nameIdx)
                    val sizeIdx = cursor.getColumnIndex(OpenableColumns.SIZE)
                    if (sizeIdx >= 0 && !cursor.isNull(sizeIdx)) size = cursor.getLong(sizeIdx)
                }
            }
        return Triple(name, size, mime)
    }

    companion object {
        private const val PLUGIN_ID = "istmo.file_picker"
        private const val GRANT_PREFS = "dev.istmo.plugins.filepicker.grants"
        private const val DEFAULT_MIME = "application/octet-stream"

        // Handle state is per process, not per backend: the backend is
        // rebuilt with every host activity, while the handles it handed
        // out keep living on the Rust side and must still resolve (and
        // release) through whichever instance is registered now.
        private val files = ConcurrentHashMap<Long, Held>()

        /**
         * Live handles per granted URI (a picked document, or a picked
         * tree for the folder and everything listed from it): picking the
         * same document twice yields two handles, one grant.
         */
        private val uriRefs = HashMap<Uri, Int>()

        /** Orphaned grants are reconciled once per process, before any handle exists. */
        private val reconciled = AtomicBoolean(false)
    }

    /** What a handle id stands for. */
    private sealed class Held {
        /** URI whose persisted grant this handle keeps alive (`uriRefs`). */
        abstract val grant: Uri

        /** The document itself. */
        abstract val document: Uri

        /**
         * Folder document this one sits in, when known (listed or created
         * in a folder): `moveDocument` needs it.
         */
        abstract val parent: Uri?

        /** The same kind of entry, now `document` under `grant`. */
        abstract fun at(document: Uri, grant: Uri, parent: Uri?): Held

        /** A document: picked, saved, or listed from / created in a tree. */
        class File(val uri: Uri, override val grant: Uri, override val parent: Uri? = null) : Held() {
            override val document: Uri get() = uri

            override fun at(document: Uri, grant: Uri, parent: Uri?): Held = File(document, grant, parent)
        }

        /** A folder `document` inside the picked `tree`. */
        class Folder(val tree: Uri, override val document: Uri, override val parent: Uri? = null) : Held() {
            override val grant: Uri get() = tree

            // A folder's grant is always its tree's.
            override fun at(document: Uri, grant: Uri, parent: Uri?): Held = Folder(grant, document, parent)
        }
    }
}
