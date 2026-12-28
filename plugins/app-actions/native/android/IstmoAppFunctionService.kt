package dev.istmo.plugins.appactions

import android.annotation.TargetApi
import android.app.appfunctions.AppFunctionException
import android.app.appfunctions.AppFunctionService
import android.app.appfunctions.ExecuteAppFunctionRequest
import android.app.appfunctions.ExecuteAppFunctionResponse
import android.app.appsearch.GenericDocument
import android.content.pm.PackageManager
import android.content.pm.SigningInfo
import android.os.CancellationSignal
import android.os.OutcomeReceiver
import dev.istmo.runtime.Bincode
import dev.istmo.runtime.IstmoHost
import dev.istmo.runtime.IstmoRuntime
import java.security.MessageDigest
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.launch
import org.json.JSONArray
import org.json.JSONObject

/**
 * Runs the actions of the app for the assistants that Android lets in. The
 * system starts it without an activity; the Rust side decides what each
 * assistant may use.
 */
@TargetApi(36)
class IstmoAppFunctionService : AppFunctionService() {
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Default)

    override fun onDestroy() {
        scope.cancel()
        super.onDestroy()
    }

    override fun onExecuteFunction(
        request: ExecuteAppFunctionRequest,
        callingPackage: String,
        callingPackageSigningInfo: SigningInfo,
        cancellationSignal: CancellationSignal,
        callback: OutcomeReceiver<ExecuteAppFunctionResponse, AppFunctionException>,
    ) {
        val job = scope.launch {
            try {
                IstmoHost.startHeadless(applicationContext)
                val answer = run(request, callingPackage, callingPackageSigningInfo)
                val error = answer.optJSONObject("error")
                if (error == null) {
                    callback.onResult(response(answer.getJSONObject("ok")))
                } else {
                    callback.onError(failure(error.getString("kind"), error.getString("message")))
                }
            } catch (e: CancellationException) {
                callback.onError(AppFunctionException(AppFunctionException.ERROR_CANCELLED, "cancelled"))
                throw e
            } catch (e: Exception) {
                callback.onError(AppFunctionException(AppFunctionException.ERROR_APP_UNKNOWN_ERROR, e.message))
            }
        }
        cancellationSignal.setOnCancelListener { job.cancel() }
    }

    private suspend fun run(
        request: ExecuteAppFunctionRequest,
        callingPackage: String,
        signing: SigningInfo,
    ): JSONObject {
        val client = JSONObject()
            .put("id", "android:$callingPackage:${fingerprint(signing)}")
            .put("name", label(callingPackage))
        val call = JSONObject()
            .put("action", request.functionIdentifier)
            .put("arguments", arguments(request.parameters))
            // A document does not tell a value from a list of one.
            .put("packed", true)
            .put("client", client)
        val answer = IstmoRuntime.call("istmo.app_actions", "run", Bincode.writeString(call.toString()))
        return JSONObject(Bincode.readString(answer).value)
    }

    private fun arguments(document: GenericDocument): JSONObject {
        val arguments = JSONObject()
        for (name in document.propertyNames) {
            val values = JSONArray()
            when (val held = document.getProperty(name)) {
                is LongArray -> held.forEach { values.put(it) }
                is DoubleArray -> held.forEach { values.put(it) }
                is BooleanArray -> held.forEach { values.put(it) }
                is Array<*> -> held.forEach { values.put(it.toString()) }
            }
            arguments.put(name, values)
        }
        return arguments
    }

    private fun response(ok: JSONObject): ExecuteAppFunctionResponse {
        val files = ok.optJSONArray("files")?.length() ?: 0
        // Android has no way to return them.
        if (files > 0) ok.put("text", listOf(ok.optString("text"), "$files files were left out.").joinToString(" ").trim())
        val text = when {
            // The words go along: they may say what the data does not.
            ok.has("data") -> {
                val data = ok.getJSONObject("data")
                if (ok.has("text") && !data.has("text")) data.put("text", ok.getString("text"))
                data.toString()
            }
            ok.has("text") -> ok.getString("text")
            else -> "Done."
        }
        val document = GenericDocument.Builder<GenericDocument.Builder<*>>("", "", "")
            .setPropertyString(ExecuteAppFunctionResponse.PROPERTY_RETURN_VALUE, text)
            .build()
        return ExecuteAppFunctionResponse(document)
    }

    private fun failure(kind: String, message: String): AppFunctionException {
        val code = when (kind) {
            "Denied" -> AppFunctionException.ERROR_DENIED
            "InvalidArguments", "NotFound" -> AppFunctionException.ERROR_INVALID_ARGUMENT
            "Cancelled" -> AppFunctionException.ERROR_CANCELLED
            else -> AppFunctionException.ERROR_APP_UNKNOWN_ERROR
        }
        return AppFunctionException(code, message)
    }

    private fun label(name: String): String = try {
        packageManager.getApplicationInfo(name, 0).loadLabel(packageManager).toString()
    } catch (_: PackageManager.NameNotFoundException) {
        name
    }

    /** Of the oldest certificate, so that what one app was given is not of another with its name. */
    private fun fingerprint(signing: SigningInfo): String {
        val certificates =
            if (signing.hasMultipleSigners()) signing.apkContentsSigners else signing.signingCertificateHistory
        val digest = MessageDigest.getInstance("SHA-256")
        val first = certificates.map { it.toByteArray() }.firstOrNull() ?: ByteArray(0)
        return digest.digest(first).joinToString("") { "%02x".format(it) }
    }
}
