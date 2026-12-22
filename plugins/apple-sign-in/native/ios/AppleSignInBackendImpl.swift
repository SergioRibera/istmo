import AuthenticationServices
import Foundation
import IstmoRuntime
import UIKit

/// Reference backend for `istmo.apple_sign_in` on iOS:
/// `ASAuthorizationAppleIDProvider` requests run by an
/// `ASAuthorizationController` anchored to the key window.
///
/// Needs the Sign in with Apple capability
/// (`com.apple.developer.applesignin`, merged into the app's entitlements
/// from this plugin's `App.entitlements.fragment`). One sign-in runs at a
/// time; cancelling the calling task closes the sheet on iOS 16+.
public final class AppleSignInBackendImpl: NSObject, AppleSignInBackend {
    // `ASAuthorizationError.Code` raw values (`ASAuthorizationError` in
    // AuthenticationServices' headers). Matched by value so the backend
    // builds against SDKs where newer cases are unavailable.
    private static let errorUnknown = 1000
    private static let errorCanceled = 1001
    private static let errorInvalidResponse = 1002
    private static let errorNotHandled = 1003
    private static let errorFailed = 1004
    private static let errorNotInteractive = 1005

    private let lock = NSLock()
    private var busy = false

    public override init() {
        super.init()
    }

    public func availability() async throws -> AppleSignIn.AppleSignInAvailability {
        .available
    }

    public func sign_in(request: AppleSignIn.AppleIdRequest) async throws -> AppleSignIn.AppleIdCredential {
        if let hash = request.hashedNonce, !Self.isSha256Hex(hash) {
            throw AppleSignIn.AppleSignInError.invalidRequest(
                "hashedNonce must be 64 lowercase hex digits (the SHA-256 of the raw nonce)")
        }
        try claim()
        defer { release() }
        let session = await MainActor.run { SignInSession() }
        return try await withTaskCancellationHandler {
            try await session.run(request)
        } onCancel: {
            Task { @MainActor in session.cancel() }
        }
    }

    public func credential_state(user: String) async throws -> AppleSignIn.CredentialState {
        try await withCheckedThrowingContinuation { continuation in
            ASAuthorizationAppleIDProvider().getCredentialState(forUserID: user) { state, error in
                switch state {
                case .notFound:
                    // The provider passes an error along with `notFound`.
                    continuation.resume(returning: .notFound)
                case _ where error != nil:
                    continuation.resume(throwing: Self.map(error))
                case .authorized:
                    continuation.resume(returning: .authorized)
                case .revoked:
                    continuation.resume(returning: .revoked)
                case .transferred:
                    continuation.resume(returning: .transferred)
                @unknown default:
                    continuation.resume(
                        throwing: AppleSignIn.AppleSignInError.backend("unknown credential state \(state.rawValue)"))
                }
            }
        }
    }

    public func revocations() -> AsyncThrowingStream<AppleSignIn.CredentialRevoked, Error> {
        AsyncThrowingStream { continuation in
            let token = NotificationCenter.default.addObserver(
                forName: ASAuthorizationAppleIDProvider.credentialRevokedNotification,
                object: nil,
                queue: nil
            ) { _ in
                let millis = UInt64(max(0, Date().timeIntervalSince1970 * 1000))
                continuation.yield(AppleSignIn.CredentialRevoked(receivedAtUnixMs: millis))
            }
            continuation.onTermination = { _ in
                NotificationCenter.default.removeObserver(token)
            }
        }
    }

    // `NSLock` is unavailable from async contexts: every locked section is
    // a synchronous helper.
    private func claim() throws {
        lock.lock()
        defer { lock.unlock() }
        if busy {
            throw AppleSignIn.AppleSignInError.alreadyInProgress
        }
        busy = true
    }

    private func release() {
        lock.lock()
        busy = false
        lock.unlock()
    }

    private static func isSha256Hex(_ value: String) -> Bool {
        value.utf8.count == 64 && value.utf8.allSatisfy { (48...57).contains($0) || (97...102).contains($0) }
    }

    static func map(_ error: Error?) -> AppleSignIn.AppleSignInError {
        guard let error = error else {
            return .backend("no credential and no error")
        }
        let nsError = error as NSError
        guard nsError.domain == ASAuthorizationErrorDomain else {
            return .backend(nsError.localizedDescription)
        }
        switch nsError.code {
        case errorCanceled:
            return .cancelled
        case errorFailed:
            return .failed(nsError.localizedDescription)
        case errorInvalidResponse:
            return .invalidResponse(nsError.localizedDescription)
        case errorNotHandled:
            return .notHandled
        case errorNotInteractive:
            return .notInteractive
        case errorUnknown:
            return .unknown(nsError.localizedDescription)
        default:
            return .backend(nsError.localizedDescription)
        }
    }

    static func credential(_ authorization: ASAuthorization) throws -> AppleSignIn.AppleIdCredential {
        guard let apple = authorization.credential as? ASAuthorizationAppleIDCredential else {
            throw AppleSignIn.AppleSignInError.invalidResponse("the authorization carries no Apple ID credential")
        }
        // Apple encodes both with `NSUTF8StringEncoding`.
        guard let tokenData = apple.identityToken, let token = String(data: tokenData, encoding: .utf8) else {
            throw AppleSignIn.AppleSignInError.invalidResponse("no identity token")
        }
        guard let codeData = apple.authorizationCode, let code = String(data: codeData, encoding: .utf8) else {
            throw AppleSignIn.AppleSignInError.invalidResponse("no authorization code")
        }
        let scopes: [AppleSignIn.AppleIdScope] = apple.authorizedScopes.compactMap { scope in
            switch scope {
            case .fullName: return .fullName
            case .email: return .email
            default: return nil
            }
        }
        let status: AppleSignIn.RealUserStatus
        switch apple.realUserStatus {
        case .likelyReal: status = .likelyReal
        case .unknown: status = .undetermined
        case .unsupported: status = .unsupported
        @unknown default: status = .unsupported
        }
        return AppleSignIn.AppleIdCredential(
            user: apple.user,
            identityToken: token,
            authorizationCode: code,
            authorizedScopes: scopes,
            email: apple.email,
            fullName: apple.fullName.flatMap(personName),
            realUserStatus: status,
            state: apple.state
        )
    }

    private static func personName(_ name: PersonNameComponents) -> AppleSignIn.PersonName? {
        let parts = AppleSignIn.PersonName(
            given: name.givenName,
            middle: name.middleName,
            family: name.familyName,
            nickname: name.nickname,
            prefix: name.namePrefix,
            suffix: name.nameSuffix
        )
        let empty = [parts.given, parts.middle, parts.family, parts.nickname, parts.prefix, parts.suffix]
            .allSatisfy { $0 == nil }
        return empty ? nil : parts
    }
}

/// One presented request: the controller, its delegate and the
/// continuation the delegate resumes. Lives on the main actor, as the
/// delegate protocols do.
@MainActor
private final class SignInSession: NSObject, ASAuthorizationControllerDelegate,
    ASAuthorizationControllerPresentationContextProviding
{
    private var continuation: CheckedContinuation<AppleSignIn.AppleIdCredential, Error>?
    private var controller: ASAuthorizationController?

    func run(_ request: AppleSignIn.AppleIdRequest) async throws -> AppleSignIn.AppleIdCredential {
        try await withCheckedThrowingContinuation { continuation in
            self.continuation = continuation
            self.perform(request)
        }
    }

    private func perform(_ request: AppleSignIn.AppleIdRequest) {
        let appleRequest = ASAuthorizationAppleIDProvider().createRequest()
        appleRequest.requestedScopes = request.scopes.map { scope in
            switch scope {
            case .fullName: return .fullName
            case .email: return .email
            }
        }
        appleRequest.nonce = request.hashedNonce
        appleRequest.state = request.state
        let controller = ASAuthorizationController(authorizationRequests: [appleRequest])
        controller.delegate = self
        controller.presentationContextProvider = self
        // The controller holds its delegate weakly; this session keeps the
        // controller, and the caller keeps the session, until it answers.
        self.controller = controller
        controller.performRequests()
    }

    func cancel() {
        if #available(iOS 16.0, *) {
            controller?.cancel()
        }
    }

    private func finish(_ result: Result<AppleSignIn.AppleIdCredential, Error>) {
        controller = nil
        guard let continuation = continuation else { return }
        self.continuation = nil
        continuation.resume(with: result)
    }

    func authorizationController(
        controller: ASAuthorizationController, didCompleteWithAuthorization authorization: ASAuthorization
    ) {
        finish(Result { try AppleSignInBackendImpl.credential(authorization) })
    }

    func authorizationController(controller: ASAuthorizationController, didCompleteWithError error: Error) {
        finish(.failure(AppleSignInBackendImpl.map(error)))
    }

    func presentationAnchor(for controller: ASAuthorizationController) -> ASPresentationAnchor {
        let windows = UIApplication.shared.connectedScenes
            .compactMap { $0 as? UIWindowScene }
            .flatMap { $0.windows }
        return windows.first(where: { $0.isKeyWindow }) ?? windows.first ?? ASPresentationAnchor()
    }
}
