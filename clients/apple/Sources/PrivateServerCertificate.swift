import CryptoKit
import Foundation
import Security

/// The rules for a server that signs its own certificate, shared by the app
/// and its Top Shelf extension so neither accepts what the other refuses.
enum PrivateServerCertificate {
    static func fingerprint(_ certificate: SecCertificate) -> String {
        Data(SHA256.hash(data: SecCertificateCopyData(certificate) as Data)).base64EncodedString()
    }

    static func chain(_ trust: SecTrust) -> [SecCertificate] {
        SecTrustCopyCertificateChain(trust) as? [SecCertificate] ?? []
    }

    /// A pinned private identity authenticates the endpoint independently of
    /// DNS names (including existing localhost-only generated certificates).
    /// Keep TLS server purpose, key-strength and validity checks. Build a new
    /// trust instead of changing the system evaluation's policies/anchors.
    static func trust(_ certificates: [SecCertificate], at date: Date) -> SecTrust? {
        guard certificates.count == 1, let leaf = certificates.first,
              let issuer = SecCertificateCopyNormalizedIssuerSequence(leaf),
              let subject = SecCertificateCopyNormalizedSubjectSequence(leaf), issuer == subject else { return nil }
        var trust: SecTrust?
        guard SecTrustCreateWithCertificates([leaf] as CFArray, SecPolicyCreateSSL(true, nil), &trust) == errSecSuccess,
              let trust,
              SecTrustSetAnchorCertificates(trust, [leaf] as CFArray) == errSecSuccess,
              SecTrustSetAnchorCertificatesOnly(trust, true) == errSecSuccess,
              SecTrustSetNetworkFetchAllowed(trust, false) == errSecSuccess,
              SecTrustSetVerifyDate(trust, date as CFDate) == errSecSuccess,
              SecTrustEvaluateWithError(trust, nil) else { return nil }
        return trust
    }
}
