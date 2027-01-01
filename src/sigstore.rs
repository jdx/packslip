//! Signing and verification through sigstore. A packslip is a sigstore
//! bundle carrying the statement as an in-toto DSSE envelope. It is signed
//! either keylessly, with an ephemeral key certified by Fulcio for an OIDC
//! identity, or with a long-lived Ed25519 key; either way the signature is
//! logged to Rekor, and the bundle carries the log entry. Signatures go to
//! the public-good Sigstore instance unless the signer names another
//! instance's Fulcio and Rekor with a signing config ([`Instance`]).

use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD as BASE64, URL_SAFE_NO_PAD};
#[cfg(feature = "sign")]
use ed25519_dalek::Signer as _;
use sha2::Digest as _;
#[cfg(feature = "sign")]
use sigstore_bundle::{BundleV03, VerificationMaterialV03};
#[cfg(feature = "sign")]
use sigstore_crypto::KeyPair;
#[cfg(feature = "sign")]
use sigstore_fulcio::FulcioClient;
#[cfg(feature = "sign")]
use sigstore_oidc::IdentityToken;
#[cfg(feature = "sign")]
use sigstore_rekor::{DsseEntry, RekorApiVersion, RekorClient};
#[cfg(feature = "sign")]
use sigstore_trust_root::{SIGSTORE_PRODUCTION_SIGNING_CONFIG, SigningConfig};
use sigstore_trust_root::{SIGSTORE_PRODUCTION_TRUSTED_ROOT, TrustedRoot};
#[cfg(feature = "sign")]
use sigstore_tsa::TimestampClient;
#[cfg(feature = "sign")]
use sigstore_types::DerCertificate;
use sigstore_types::{Artifact, Bundle, DerPublicKey, Sha256Hash, SignatureContent};
#[cfg(feature = "sign")]
use sigstore_types::{DsseEnvelope, DsseSignature, KeyId, PayloadBytes, SignatureBytes};
use sigstore_verify::VerificationPolicy;

#[cfg(feature = "sign")]
use crate::minisign::SecretKey;
use crate::minisign::{PublicKey, key_id_hex};

pub const GITHUB_ISSUER: &str = "https://token.actions.githubusercontent.com";
pub const GITLAB_ISSUER: &str = "https://gitlab.com";
pub const IN_TOTO_PAYLOAD_TYPE: &str = "application/vnd.in-toto+json";

/// The environment variable a caller may set to hand over an OIDC token
/// directly, when no ambient CI credential is available.
pub const TOKEN_ENV: &str = "SIGSTORE_ID_TOKEN";

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(
        "no OIDC identity available: run inside a CI job with an id-token permission, or set {TOKEN_ENV}"
    )]
    NoIdentity,
    #[error("identity token: {0}")]
    Token(String),
    #[error("signing: {0}")]
    Sign(String),
    #[error("transparency log: {0}")]
    Log(String),
    #[error("bundle is not valid JSON: {0}")]
    BundleJson(String),
    #[error("bundle does not carry a DSSE envelope")]
    NotDsse,
    #[error("bundle payload type is {0:?}, expected {IN_TOTO_PAYLOAD_TYPE}")]
    PayloadType(String),
    #[error("bundle payload is not an in-toto statement: {0}")]
    Payload(String),
    #[error("trusted root: {0}")]
    TrustedRoot(String),
    #[error("bundle does not verify: {0}")]
    Verification(String),
    #[error("signature does not verify with the pinned key {0}")]
    BadKeySignature(String),
    #[error("bundle carries a certificate but a key was pinned; pin an identity instead")]
    KeyPinnedForCertificate,
    #[error("bundle carries a public key hint but an identity was pinned; pin the key instead")]
    IdentityPinnedForKey,
    #[error("signed by {actual:?}, expected an identity starting with {expected:?}")]
    IdentityPrefix { actual: String, expected: String },
    #[error("bundle has no transparency log entry; pass --allow-unlogged to accept one")]
    Unlogged,
    #[error(
        "no identity to verify against for {0:?}: pass --identity, --identity-prefix, or --issuer for a keyless release, or --pubkey for a key-signed one"
    )]
    NoPolicy(String),
    /// Like [`Error::NoPolicy`], for a command that has no key to pin.
    #[error(
        "no identity to verify against for {0:?}: pass --identity, --identity-prefix, or --issuer"
    )]
    NoIdentityPolicy(String),
}

#[cfg(feature = "sign")]
fn runtime() -> Result<tokio::runtime::Runtime, Error> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| Error::Sign(format!("tokio runtime: {e}")))
}

/// An OIDC identity ready to sign with, and what Fulcio is expected to put
/// in the certificate for it.
#[cfg(feature = "sign")]
pub struct OidcIdentity {
    token: IdentityToken,
    /// The certificate subject identity the token's claims predict: a
    /// workflow URI for CI, an email for a person. The certificate decides;
    /// see [`Signer::certify`].
    pub identity: String,
    pub issuer: String,
}

#[cfg(feature = "sign")]
impl std::fmt::Debug for OidcIdentity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OidcIdentity")
            .field("identity", &self.identity)
            .field("issuer", &self.issuer)
            .finish_non_exhaustive()
    }
}

#[cfg(feature = "sign")]
impl OidcIdentity {
    fn from_token(token: IdentityToken) -> Result<OidcIdentity, Error> {
        let identity = certificate_identity(token.expose_secret())?;
        Ok(OidcIdentity {
            issuer: token.issuer().to_string(),
            identity,
            token,
        })
    }
}

/// The identity from `SIGSTORE_ID_TOKEN`, or the ambient CI credential
/// (GitHub Actions, GitLab CI, Buildkite, and the others sigstore knows).
#[cfg(feature = "sign")]
pub fn ambient_identity() -> Result<OidcIdentity, Error> {
    if let Ok(raw) = std::env::var(TOKEN_ENV)
        && !raw.trim().is_empty()
    {
        let token = IdentityToken::from_jwt(raw.trim()).map_err(|e| Error::Token(e.to_string()))?;
        return OidcIdentity::from_token(token);
    }
    let rt = runtime()?;
    let detected = rt
        .block_on(IdentityToken::detect_ambient())
        .map_err(|e| Error::Token(e.to_string()))?;
    match detected {
        Some(token) => OidcIdentity::from_token(token),
        None => Err(Error::NoIdentity),
    }
}

/// What the public-good Fulcio writes as the certificate's subject for this
/// token: for CI tokens the workflow URI, otherwise the verified email or
/// the subject. Another instance maps its issuers as it is configured to,
/// so this is a prediction; `Certified::identity` is the certificate's.
pub fn certificate_identity(jwt: &str) -> Result<String, Error> {
    let payload = jwt
        .split('.')
        .nth(1)
        .ok_or_else(|| Error::Token("not a JWT".into()))?;
    let bytes = URL_SAFE_NO_PAD
        .decode(payload)
        .map_err(|_| Error::Token("payload is not base64url".into()))?;
    let claims: serde_json::Value =
        serde_json::from_slice(&bytes).map_err(|e| Error::Token(e.to_string()))?;
    let str_claim = |name: &str| claims.get(name).and_then(|v| v.as_str());
    let issuer = str_claim("iss").unwrap_or_default();
    if issuer == GITHUB_ISSUER
        && let Some(workflow) = str_claim("job_workflow_ref")
    {
        return Ok(format!("https://github.com/{workflow}"));
    }
    if let Some(ci_config) = str_claim("ci_config_ref_uri") {
        return Ok(format!("https://{ci_config}"));
    }
    if let Some(email) = str_claim("email")
        && claims
            .get("email_verified")
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
    {
        return Ok(email.to_string());
    }
    str_claim("sub")
        .map(str::to_string)
        .ok_or_else(|| Error::Token("no sub claim".into()))
}

/// Who signs.
#[cfg(feature = "sign")]
pub enum Signer {
    /// Keyless, with an OIDC identity.
    Oidc(OidcIdentity),
    /// A long-lived Ed25519 key. With `log`, the signature is recorded in
    /// Rekor; without it the bundle carries no log entry and consumers
    /// must opt in to accept it.
    Key { key: SecretKey, log: bool },
}

#[cfg(feature = "sign")]
impl Signer {
    /// The `identity` block a document signed by this signer declares. For
    /// a keyless signer this predicts the certificate's identity from the
    /// token's claims; declare [`Certified::identity`] in what you sign.
    pub fn identity(&self) -> crate::model::Identity {
        match self {
            Signer::Oidc(oidc) => crate::model::Identity {
                scheme: crate::model::Scheme::SigstoreOidc,
                key_id: oidc.identity.clone(),
                issuer: Some(oidc.issuer.clone()),
                pin_workflow: None,
            },
            Signer::Key { key, .. } => crate::model::Identity {
                scheme: crate::model::Scheme::SigstoreKey,
                key_id: key_id_hex(&key.public_key().key_id),
                issuer: None,
                pin_workflow: None,
            },
        }
    }
}

/// The Ed25519 public key as DER SubjectPublicKeyInfo, which is how
/// sigstore and Rekor want keys.
pub fn spki_der(key: &PublicKey) -> Vec<u8> {
    const PREFIX: [u8; 12] = [
        0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x03, 0x21, 0x00,
    ];
    let mut der = PREFIX.to_vec();
    der.extend_from_slice(key.key.as_bytes());
    der
}

#[cfg(feature = "sign")]
fn spki_pem(key: &PublicKey) -> String {
    let b64 = BASE64.encode(spki_der(key));
    let mut pem = String::from("-----BEGIN PUBLIC KEY-----\n");
    for chunk in b64.as_bytes().chunks(64) {
        pem.push_str(std::str::from_utf8(chunk).unwrap_or_default());
        pem.push('\n');
    }
    pem.push_str("-----END PUBLIC KEY-----\n");
    pem
}

/// The key hint a bundle carries for a pinned key: base64 of the sha256
/// of the DER key, the convention cosign uses.
pub fn key_hint(key: &PublicKey) -> String {
    BASE64.encode(sha2::Sha256::digest(spki_der(key)))
}

/// The Sigstore instance a signature goes to: the Fulcio CA that certifies
/// a keyless signer, and the Rekor log that records every logged signature.
///
/// packslip logs to a Rekor v1 log. Rekor v2 takes no DSSE entries, logs no
/// pure Ed25519 signature, and gives an entry no integrated time, so a
/// signing config must list an eligible v1 log even when it also lists a v2
/// one. A signature is recorded in one log, whatever the config's log
/// selector asks: a packslip bundle carries one log entry, and that entry is
/// what consumers check.
#[cfg(feature = "sign")]
#[derive(Debug, Clone)]
pub struct Instance {
    /// None for an instance that only logs key signatures.
    fulcio_url: Option<String>,
    rekor_url: String,
    /// The timestamp authority a keyless signature is also stamped by, when
    /// the instance runs one. A Rekor v1 entry's integrated time is enough
    /// without it.
    tsa_url: Option<String>,
}

#[cfg(feature = "sign")]
impl Instance {
    /// The public-good instance, from the signing config built into
    /// sigstore.
    pub fn public_good() -> Result<Self, Error> {
        Self::from_signing_config(SIGSTORE_PRODUCTION_SIGNING_CONFIG)
    }

    /// The instance a Sigstore `signing_config.json` describes, such as one
    /// `cosign signing-config create` writes for a private deployment.
    /// Consumers then verify against that instance's `trusted_root.json`.
    pub fn from_signing_config(json: &str) -> Result<Self, Error> {
        let config = SigningConfig::from_json(json).map_err(signing_config_error)?;
        let Some(rekor) = config.rekor_url(Some(RekorApiVersion::V1.major())) else {
            return Err(signing_config_error(
                "it lists no current Rekor v1 log; packslip records signatures in a Rekor v1 log",
            ));
        };
        Ok(Self {
            fulcio_url: config.fulcio_url().map(|e| e.url.clone()),
            rekor_url: rekor.url.clone(),
            tsa_url: config.tsa_url().map(|e| e.url.clone()),
        })
    }

    /// The Fulcio CA that certifies keyless signers, if the instance runs
    /// one.
    pub fn fulcio_url(&self) -> Option<&str> {
        self.fulcio_url.as_deref()
    }

    /// The Rekor v1 log signatures are recorded in.
    pub fn rekor_url(&self) -> &str {
        &self.rekor_url
    }

    /// The timestamp authority keyless signatures are also stamped by, if
    /// the instance runs one.
    pub fn tsa_url(&self) -> Option<&str> {
        self.tsa_url.as_deref()
    }

    fn required_fulcio_url(&self) -> Result<&str, Error> {
        self.fulcio_url.as_deref().ok_or_else(|| {
            signing_config_error(
                "it lists no current Fulcio CA, which keyless signing needs; sign with --key",
            )
        })
    }
}

/// A signing config that cannot be used, reported as a signing error:
/// [`Error`] is exhaustive, so a variant of its own would break the API.
#[cfg(feature = "sign")]
fn signing_config_error(why: impl std::fmt::Display) -> Error {
    Error::Sign(format!("signing config: {why}"))
}

/// A Fulcio client that sends the identity token only over HTTPS, or plain
/// HTTP to a loopback address (a port-forward, a test), and follows a
/// redirect only to such a URL.
#[cfg(feature = "sign")]
fn fulcio_client(url: &str) -> Result<FulcioClient, Error> {
    use sigstore_fulcio::reqwest;

    fn sends_token_safely(url: &reqwest::Url) -> bool {
        let host = url.host_str().unwrap_or_default();
        let host = host.trim_start_matches('[').trim_end_matches(']');
        url.scheme() == "https"
            || url.scheme() == "http"
                && (host.eq_ignore_ascii_case("localhost")
                    || host
                        .parse::<std::net::IpAddr>()
                        .is_ok_and(|ip| ip.is_loopback()))
    }

    let parsed = reqwest::Url::parse(url)
        .map_err(|e| signing_config_error(format!("Fulcio URL {url:?}: {e}")))?;
    if !sends_token_safely(&parsed) {
        return Err(signing_config_error(format!(
            "Fulcio URL {url:?} is not https, so the identity token would cross the network in cleartext; plain http is accepted only for a loopback address"
        )));
    }
    let http = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(30))
        .user_agent(concat!("packslip/", env!("CARGO_PKG_VERSION")))
        .redirect(reqwest::redirect::Policy::custom(|attempt| {
            if attempt.previous().len() >= 10 {
                attempt.error("too many redirects")
            } else if sends_token_safely(attempt.url()) {
                attempt.follow()
            } else {
                attempt.error("Fulcio redirected to a URL that is not https")
            }
        }))
        .build()
        .map_err(|e| Error::Sign(format!("Fulcio: {e}")))?;
    FulcioClient::builder(url)
        .with_http_client(http)
        .build()
        .map_err(|e| Error::Sign(format!("Fulcio: {e}")))
}

/// A signer ready to sign through one instance. A keyless signer holds an
/// ephemeral key and the certificate the instance's Fulcio issued for it,
/// so [`Certified::identity`] is the identity that certificate names.
#[cfg(feature = "sign")]
pub struct Certified {
    instance: Instance,
    signer: CertifiedSigner,
}

#[cfg(feature = "sign")]
enum CertifiedSigner {
    Keyless {
        key_pair: KeyPair,
        certificate: DerCertificate,
        identity: String,
        issuer: String,
        not_before: jiff::Timestamp,
        not_after: jiff::Timestamp,
    },
    Key {
        key: SecretKey,
        log: bool,
    },
}

#[cfg(feature = "sign")]
impl Signer {
    /// Get ready to sign through `instance`. A keyless signer asks the
    /// instance's Fulcio for a certificate now. Fulcio decides the identity
    /// a certificate names from its own configuration for the token's
    /// issuer, so a statement should declare [`Certified::identity`], not
    /// [`Signer::identity`], which only predicts it from the token's claims.
    ///
    /// A Fulcio certificate is valid for minutes, so certify once the
    /// statement's slow parts (reading and digesting artifacts) are done.
    pub fn certify(self, instance: &Instance) -> Result<Certified, Error> {
        let signer = match self {
            Signer::Oidc(oidc) => {
                let fulcio = fulcio_client(instance.required_fulcio_url()?)?;
                let key_pair =
                    KeyPair::generate_ecdsa_p256().map_err(|e| Error::Sign(e.to_string()))?;
                let issued = runtime()?
                    .block_on(fulcio.create_signing_certificate(&oidc.token, &key_pair))
                    .map_err(|e| Error::Sign(format!("Fulcio: {e}")))?;
                let certificate = issued.leaf_certificate().clone();
                let info = sigstore_crypto::parse_certificate_info(&certificate)
                    .map_err(|e| Error::Sign(format!("Fulcio certificate: {e}")))?;
                let identity = info
                    .identity
                    .map(|san| san.as_str().to_owned())
                    .filter(|san| !san.is_empty())
                    .ok_or_else(|| {
                        Error::Sign("the Fulcio certificate names no subject identity".into())
                    })?;
                let issuer = info.issuer.filter(|i| !i.is_empty()).ok_or_else(|| {
                    Error::Sign("the Fulcio certificate names no OIDC issuer".into())
                })?;
                CertifiedSigner::Keyless {
                    key_pair,
                    certificate,
                    identity,
                    issuer,
                    not_before: info.not_before,
                    not_after: info.not_after,
                }
            }
            Signer::Key { key, log } => CertifiedSigner::Key { key, log },
        };
        Ok(Certified {
            instance: instance.clone(),
            signer,
        })
    }
}

#[cfg(feature = "sign")]
impl Certified {
    /// The `identity` block a document signed by this signer declares. For
    /// a keyless signer it is the certificate's subject identity and issuer.
    pub fn identity(&self) -> crate::model::Identity {
        match &self.signer {
            CertifiedSigner::Keyless {
                identity, issuer, ..
            } => crate::model::Identity {
                scheme: crate::model::Scheme::SigstoreOidc,
                key_id: identity.clone(),
                issuer: Some(issuer.clone()),
                pin_workflow: None,
            },
            CertifiedSigner::Key { key, .. } => crate::model::Identity {
                scheme: crate::model::Scheme::SigstoreKey,
                key_id: key_id_hex(&key.public_key().key_id),
                issuer: None,
                pin_workflow: None,
            },
        }
    }

    /// Sign `statement` (the payload bytes) into a sigstore bundle,
    /// returned as JSON. For a keyless signer, a packslip release or release
    /// list whose `identity` names another signer than the certificate, or
    /// that consumers could not read, is refused before anything is logged,
    /// since no consumer would accept the bundle. Another in-toto statement
    /// is signed as it is. A key signs whatever it is given, so a test can
    /// make the mismatched bundle a verifier must refuse.
    pub fn sign(self, statement: &[u8]) -> Result<String, Error> {
        if matches!(self.signer, CertifiedSigner::Keyless { .. }) {
            check_declared_signer(statement, &self.identity())?;
        }
        let rt = runtime()?;
        let bundle = match self.signer {
            CertifiedSigner::Keyless {
                key_pair,
                certificate,
                not_before,
                not_after,
                ..
            } => {
                // What sigstore-sign checked of any statement it signed.
                serde_json::from_slice::<sigstore_types::Statement>(statement)
                    .map_err(|e| Error::Payload(e.to_string()))?;
                let pae = sigstore_types::pae(IN_TOTO_PAYLOAD_TYPE, statement);
                let signature = key_pair
                    .sign(&pae)
                    .map_err(|e| Error::Sign(e.to_string()))?;
                let envelope = DsseEnvelope::new(
                    IN_TOTO_PAYLOAD_TYPE.to_string(),
                    PayloadBytes::from_bytes(statement),
                    DsseSignature::new(signature.clone(), KeyId::default()),
                );
                let entry = DsseEntry::new(&envelope, &certificate)
                    .map_err(|e| Error::Log(e.to_string()))?;
                let rekor = RekorClient::new(self.instance.rekor_url())
                    .map_err(|e| Error::Log(e.to_string()))?;
                let log_entry = rt
                    .block_on(rekor.create_dsse_entry(entry))
                    .map_err(|e| Error::Log(e.to_string()))?
                    .to_bundle_entry(sigstore_types::KindVersion::DsseV001)
                    .map_err(|e| Error::Log(e.to_string()))?;
                check_certificate_lifetime(
                    log_entry.integrated_time,
                    not_before,
                    not_after,
                    self.instance.tsa_url().is_some(),
                )?;
                let mut bundle = BundleV03::with_certificate_and_dsse(certificate, envelope)
                    .with_tlog_entry(log_entry);
                if let Some(tsa) = self.instance.tsa_url() {
                    let tsa = TimestampClient::new(tsa)
                        .map_err(|e| Error::Sign(format!("timestamp authority: {e}")))?;
                    let timestamp = rt
                        .block_on(tsa.timestamp_signature(&signature))
                        .map_err(|e| Error::Sign(format!("timestamp authority: {e}")))?;
                    bundle = bundle.with_rfc3161_timestamp(timestamp);
                }
                bundle.into_bundle()
            }
            CertifiedSigner::Key { key, log } => {
                let pae = sigstore_types::pae(IN_TOTO_PAYLOAD_TYPE, statement);
                let signature = key.signing_key().sign(&pae);
                let envelope = DsseEnvelope::new(
                    IN_TOTO_PAYLOAD_TYPE.to_string(),
                    PayloadBytes::from_bytes(statement),
                    DsseSignature::new(
                        SignatureBytes::from_bytes(&signature.to_bytes()),
                        KeyId::default(),
                    ),
                );
                let public = key.public_key();
                let mut bundle = BundleV03::new(
                    VerificationMaterialV03::PublicKey {
                        hint: key_hint(&public),
                    },
                    SignatureContent::DsseEnvelope(envelope.clone()),
                );
                if log {
                    // sigstore-rekor builds a DSSE entry only from a certificate,
                    // so a key-signed one is deserialized from its wire form.
                    let entry: DsseEntry = serde_json::from_value(serde_json::json!({
                        "apiVersion": "0.0.1",
                        "kind": "dsse",
                        "spec": {
                            "proposedContent": {
                                "envelope": serde_json::to_string(&envelope)
                                    .map_err(|e| Error::Sign(e.to_string()))?,
                                "verifiers": [BASE64.encode(spki_pem(&public))],
                            },
                        },
                    }))
                    .map_err(|e| Error::Sign(e.to_string()))?;
                    let rekor = RekorClient::new(self.instance.rekor_url())
                        .map_err(|e| Error::Log(e.to_string()))?;
                    let log_entry = rt
                        .block_on(rekor.create_dsse_entry(entry))
                        .map_err(|e| Error::Log(e.to_string()))?;
                    let entry = log_entry
                        .to_bundle_entry(sigstore_types::KindVersion::DsseV001)
                        .map_err(|e| Error::Log(e.to_string()))?;
                    bundle = bundle.with_tlog_entry(entry);
                }
                bundle.into_bundle()
            }
        };
        wait_for_integrated_time(&bundle, jiff::Timestamp::now());
        bundle.to_json().map_err(|e| Error::Sign(e.to_string()))
    }
}

/// How long before the certificate expires the log must integrate a keyless
/// entry when a timestamp authority will also stamp it: the timestamp
/// client's 30-second request timeout, plus room for the log's and the
/// authority's clocks to differ. The authority's time is signed, and reading
/// it needs the instance's trusted root, which signing does not have.
#[cfg(feature = "sign")]
const TIMESTAMP_ALLOWANCE: jiff::SignedDuration = jiff::SignedDuration::from_secs(60);

/// Verification needs every time it checks to fall inside the certificate's
/// validity: the log's integrated time, which signing reads as the log
/// reported it rather than by this machine's clock, and the timestamp
/// authority's, which comes within [`TIMESTAMP_ALLOWANCE`] after it.
#[cfg(feature = "sign")]
fn check_certificate_lifetime(
    integrated: Option<jiff::Timestamp>,
    not_before: jiff::Timestamp,
    not_after: jiff::Timestamp,
    timestamped: bool,
) -> Result<(), Error> {
    let Some(integrated) = integrated else {
        return Err(Error::Log(
            "the log reported no integrated time for the entry, which verification needs".into(),
        ));
    };
    if !(not_before..=not_after).contains(&integrated) {
        return Err(Error::Log(format!(
            "the log integrated the entry at {integrated}, outside the certificate's validity from {not_before} to {not_after}"
        )));
    }
    if timestamped && integrated + TIMESTAMP_ALLOWANCE > not_after {
        return Err(Error::Log(format!(
            "the log integrated the entry at {integrated}, too close to the certificate's expiry at {not_after} for the timestamp to fall inside it; certify the signer again"
        )));
    }
    Ok(())
}

/// Refuse a packslip release or release list that declares another signer
/// than `signer`, read by the rules consumers read it with: a keyless
/// signer's certificate identity and issuer, or a key's id. An in-toto
/// statement with another predicate declares no packslip signer.
#[cfg(feature = "sign")]
fn check_declared_signer(statement: &[u8], signer: &crate::model::Identity) -> Result<(), Error> {
    use crate::model::{PREDICATE_TYPE, RELEASES_PREDICATE_TYPE, Scheme};
    let parsed: serde_json::Value =
        serde_json::from_slice(statement).map_err(|e| Error::Payload(e.to_string()))?;
    let declared = match parsed["predicateType"].as_str() {
        Some(PREDICATE_TYPE) => serde_json::from_slice::<crate::model::Statement>(statement)
            .map(|statement| statement.predicate.identity),
        Some(RELEASES_PREDICATE_TYPE) => {
            serde_json::from_slice::<crate::model::ReleaseListStatement>(statement)
                .map(|list| list.predicate.identity)
        }
        _ => return Ok(()),
    }
    .map_err(|e| Error::Payload(e.to_string()))?;
    let same_signer = declared.scheme == signer.scheme
        && match signer.scheme {
            Scheme::SigstoreOidc => declared.key_id == signer.key_id,
            Scheme::SigstoreKey => declared.key_id.eq_ignore_ascii_case(&signer.key_id),
        };
    if !same_signer {
        return Err(Error::Sign(format!(
            "the statement declares signer {:?} ({:?}), but it is being signed by {:?} ({:?}); declare the signer's identity (Certified::identity)",
            declared.key_id, declared.scheme, signer.key_id, signer.scheme
        )));
    }
    if declared.issuer != signer.issuer {
        return Err(Error::Sign(format!(
            "the statement declares issuer {:?}, but the certificate names {:?}",
            declared.issuer.unwrap_or_default(),
            signer.issuer.clone().unwrap_or_default()
        )));
    }
    Ok(())
}

/// Sign `statement` (the payload bytes) into a sigstore bundle with the
/// public-good instance, returned as JSON.
#[cfg(feature = "sign")]
pub fn sign(signer: Signer, statement: &[u8]) -> Result<String, Error> {
    sign_with(signer, statement, &Instance::public_good()?)
}

/// Sign `statement` (the payload bytes) into a sigstore bundle with
/// `instance`'s Fulcio and Rekor, returned as JSON. The statement must
/// already declare the identity Fulcio certifies; to learn it first, use
/// [`Signer::certify`] and [`Certified::sign`].
#[cfg(feature = "sign")]
pub fn sign_with(signer: Signer, statement: &[u8], instance: &Instance) -> Result<String, Error> {
    signer.certify(instance)?.sign(statement)
}

/// The longest [`sign`] waits for the local clock to reach a log entry's
/// integrated time.
#[cfg(feature = "sign")]
const MAX_INTEGRATION_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

/// Rekor stamps an entry with its own clock, and a verifier rejects an
/// entry integrated after its own current time, with no allowance for
/// skew. A signer whose clock trails Rekor's by a fraction of a second
/// would then see the bundle it just made as future-dated if it verified
/// it straight away, as `packslip create` and the action do. Waiting here
/// until the local clock reaches the entry's integrated time removes that
/// race without loosening verification. The wait is capped: a clock
/// further behind than [`MAX_INTEGRATION_WAIT`] is a fault verification
/// should report.
#[cfg(feature = "sign")]
fn wait_for_integrated_time(bundle: &Bundle, now: jiff::Timestamp) {
    if let Some(wait) = integration_wait(bundle, now) {
        std::thread::sleep(wait);
    }
}

/// How long until `now` reaches the latest integrated time in `bundle`,
/// capped at [`MAX_INTEGRATION_WAIT`]; none when it already has.
#[cfg(feature = "sign")]
fn integration_wait(bundle: &Bundle, now: jiff::Timestamp) -> Option<std::time::Duration> {
    let latest = bundle
        .verification_material
        .tlog_entries
        .iter()
        .filter_map(|e| e.integrated_time)
        .max()?;
    let ahead = std::time::Duration::try_from(latest.duration_since(now)).ok()?;
    (!ahead.is_zero()).then(|| ahead.min(MAX_INTEGRATION_WAIT))
}

/// Who a consumer accepts as a keyless signer.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Policy {
    /// The exact OIDC issuer, when pinned.
    pub issuer: Option<String>,
    /// The certificate identity, when pinned. A GitHub or GitLab
    /// repository's name in it matches in any ASCII case, as the forge
    /// resolves it; the rest of the identity, including a workflow's path
    /// and ref, matches exactly.
    pub identity: Option<String>,
    /// A prefix the certificate identity must start with, for pinning a
    /// repository rather than one workflow file and ref. A GitHub or GitLab
    /// repository's name in it matches in any ASCII case, as the forge
    /// resolves it; the rest of the prefix matches exactly.
    pub identity_prefix: Option<String>,
}

impl Policy {
    /// An identity-prefix policy for a project on a forge the tooling
    /// knows: `github.com/owner/repo` must be signed by a workflow of that
    /// repository through GitHub's issuer, and likewise for gitlab.com.
    /// That is narrower than what the name implies, which also accepts a
    /// reusable workflow of another repository when the certificate's
    /// source repository is the project's: verify under
    /// [`crate::forge::policy`] and then apply
    /// [`crate::forge::check_source`] for that, as
    /// [`crate::verify::verify_forge`] does.
    pub fn for_project(project: &str) -> Option<Policy> {
        // A GitHub project may name a tool inside a monorepo
        // (`github.com/owner/repo/tool`); the workflow that signs it
        // belongs to the repository, so only owner and repo form the pin.
        if let Some((host, owner, repo)) = crate::model::repository(project) {
            return Some(Policy {
                issuer: Some(GITHUB_ISSUER.into()),
                identity: None,
                identity_prefix: Some(format!("https://{host}/{owner}/{repo}/")),
            });
        }
        let (host, path) = project.split_once('/')?;
        if path.is_empty() || path.split('/').count() < 2 {
            return None;
        }
        match host {
            // GitLab subgroups make project paths arbitrary depth, so the
            // whole path is the pin and subpaths are not distinguished.
            "gitlab.com" => Some(Policy {
                issuer: Some(GITLAB_ISSUER.into()),
                identity: None,
                identity_prefix: Some(format!("https://gitlab.com/{path}//")),
            }),
            _ => None,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.issuer.is_none() && self.identity.is_none() && self.identity_prefix.is_none()
    }

    /// One line saying what the policy pins.
    pub fn describe(&self) -> String {
        let mut parts = Vec::new();
        if let Some(id) = &self.identity {
            parts.push(format!("identity {id}"));
        }
        if let Some(prefix) = &self.identity_prefix {
            parts.push(format!("identity under {prefix}"));
        }
        if let Some(issuer) = &self.issuer {
            parts.push(format!("issuer {issuer}"));
        }
        parts.join(", ")
    }
}

/// What the consumer pinned.
pub enum Trust<'a> {
    /// An identity policy for a keyless bundle.
    Identity(&'a Policy),
    /// A long-lived public key for a key-signed bundle.
    Key(&'a PublicKey),
}

impl Trust<'_> {
    /// One line saying what is pinned.
    pub fn describe(&self) -> String {
        match self {
            Trust::Identity(policy) => policy.describe(),
            Trust::Key(key) => format!("key {}", key_id_hex(&key.key_id)),
        }
    }
}

/// Who signed, as verification established it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SignedBy {
    /// A certificate identity and its issuer.
    Identity { identity: String, issuer: String },
    /// The pinned key, by minisign key id.
    Key { key_id: String },
}

/// What verifying a bundle established.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BundleVerified {
    /// The signed statement bytes, exactly as they were signed.
    pub statement: Vec<u8>,
    pub signed_by: SignedBy,
    /// When Rekor integrated the entry, as a Unix timestamp; none for an
    /// unlogged bundle a consumer chose to accept.
    pub integrated_time: Option<i64>,
}

/// Fulcio's Source Repository URI extension.
const SOURCE_REPOSITORY_URI: &str = "1.3.6.1.4.1.57264.1.12";
/// Fulcio's Source Repository Identifier extension: GitHub's
/// `repository_id`, GitLab's `project_id`.
const SOURCE_REPOSITORY_ID: &str = "1.3.6.1.4.1.57264.1.15";
/// Fulcio's Source Repository Owner URI extension.
const SOURCE_REPOSITORY_OWNER_URI: &str = "1.3.6.1.4.1.57264.1.16";
/// Fulcio's Source Repository Owner Identifier extension: GitHub's
/// `repository_owner_id`, GitLab's `namespace_id`.
const SOURCE_REPOSITORY_OWNER_ID: &str = "1.3.6.1.4.1.57264.1.17";
/// Fulcio's Deployment Environment extension: the `environment` claim of
/// the forge's OIDC token.
const DEPLOYMENT_ENVIRONMENT: &str = "1.3.6.1.4.1.57264.1.23";

/// The text a DER certificate records in one of Fulcio's extensions, or none
/// when it lacks the extension. Fulcio encodes these as DER UTF8Strings inside
/// the extension's octet string. An empty value means the forge had none to
/// give.
fn extension_text(cert: &x509_cert::Certificate, oid: &str) -> Result<Option<String>, Error> {
    use x509_cert::der::Decode as _;
    use x509_cert::der::asn1::Utf8StringRef;
    use x509_cert::der::oid::ObjectIdentifier;

    let oid = ObjectIdentifier::new_unwrap(oid);
    let Some(ext) = cert
        .tbs_certificate()
        .extensions()
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .find(|e| e.extn_id == oid)
    else {
        return Ok(None);
    };
    let text = Utf8StringRef::from_der(ext.extn_value.as_bytes()).map_err(|e| {
        Error::Verification(format!("certificate extension {oid} is malformed: {e}"))
    })?;
    Ok(Some(text.as_str().to_string()).filter(|s| !s.is_empty()))
}

/// Parse a DER certificate, verifying nothing.
fn parse_certificate(der: &[u8]) -> Result<x509_cert::Certificate, Error> {
    use x509_cert::der::Decode as _;

    x509_cert::Certificate::from_der(der)
        .map_err(|e| Error::Verification(format!("certificate does not parse: {e}")))
}

/// The repository a keyless signer's CI run was based on, as Fulcio
/// recorded it in the certificate from the forge's OIDC token.
///
/// A forge's numeric repository ID does not change when a repository is
/// renamed or transferred to another owner, so it tells the same repository
/// from a new one that took its old name. [`crate::forge::check`] compares
/// only that ID; the owner's fields describe who owned the repository when
/// the certificate was issued and are not part of a project's identity.
/// GitHub Actions and GitLab CI certificates carry all four fields;
/// certificates Fulcio issued before it recorded them, and those for other
/// identities, carry none.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[non_exhaustive]
pub struct SourceRepository {
    /// The repository's URL when the certificate was issued:
    /// `https://github.com/owner/repo`.
    pub uri: String,
    /// The forge's immutable repository ID, a decimal string on GitHub and
    /// GitLab.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// The owner's URL when the certificate was issued:
    /// `https://github.com/owner`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub owner_uri: Option<String>,
    /// The forge's immutable ID of the repository's owner (a GitHub user or
    /// organization, a GitLab namespace).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub owner_id: Option<String>,
}

impl SourceRepository {
    /// A source repository with only its URL, as a certificate from before
    /// Fulcio recorded the IDs has. With [`SourceRepository::with_id`] and
    /// [`SourceRepository::with_owner`], it describes a certificate without
    /// one at hand, for a consumer's tests of [`crate::forge::check`].
    pub fn new(uri: impl Into<String>) -> SourceRepository {
        SourceRepository {
            uri: uri.into(),
            id: None,
            owner_uri: None,
            owner_id: None,
        }
    }

    /// With the forge's repository ID.
    pub fn with_id(self, id: impl Into<String>) -> SourceRepository {
        SourceRepository {
            id: Some(id.into()),
            ..self
        }
    }

    /// With the owner's URL (`https://github.com/owner`) and the forge's ID
    /// for it.
    pub fn with_owner(self, uri: impl Into<String>, id: impl Into<String>) -> SourceRepository {
        SourceRepository {
            owner_uri: Some(uri.into()),
            owner_id: Some(id.into()),
            ..self
        }
    }

    /// The source repository a DER certificate records, or none when it has
    /// no Source Repository URI extension. Verifies nothing.
    pub fn from_certificate(der: &[u8]) -> Result<Option<SourceRepository>, Error> {
        let cert = parse_certificate(der)?;
        let value = |oid: &str| extension_text(&cert, oid);
        let Some(uri) = value(SOURCE_REPOSITORY_URI)? else {
            return Ok(None);
        };
        Ok(Some(SourceRepository {
            uri,
            id: value(SOURCE_REPOSITORY_ID)?,
            owner_uri: value(SOURCE_REPOSITORY_OWNER_URI)?,
            owner_id: value(SOURCE_REPOSITORY_OWNER_ID)?,
        }))
    }
}

/// The source repository the signing certificate in a bundle records:
/// none for a key-signed bundle or a certificate without the extensions.
/// Verifies nothing. It may filter discovery candidates, but establishes no
/// authority: authenticate the bundle before trusting the returned identity.
/// [`crate::verify::verify_forge`] does both.
pub fn source_repository(bundle_json: &str) -> Result<Option<SourceRepository>, Error> {
    let bundle = Bundle::from_json(bundle_json).map_err(|e| Error::BundleJson(e.to_string()))?;
    match bundle.signing_certificate() {
        Some(cert) => SourceRepository::from_certificate(cert.as_bytes()),
        None => Ok(None),
    }
}

/// The deployment environment the signing certificate in a bundle records:
/// the GitHub or GitLab environment of the CI job that signed. None for a
/// key-signed bundle or a job without an environment.
///
/// Verifies nothing, so authenticate the bundle before trusting the returned
/// name. Every repository can have an environment of any name, so the name
/// says something only about a signer whose repository is checked too.
pub fn deployment_environment(bundle_json: &str) -> Result<Option<String>, Error> {
    let bundle = Bundle::from_json(bundle_json).map_err(|e| Error::BundleJson(e.to_string()))?;
    match bundle.signing_certificate() {
        Some(cert) => extension_text(&parse_certificate(cert.as_bytes())?, DEPLOYMENT_ENVIRONMENT),
        None => Ok(None),
    }
}

/// The trusted root: a file's contents, or the production root embedded in
/// this build.
pub fn trusted_root(json: Option<&str>) -> Result<TrustedRoot, Error> {
    TrustedRoot::from_json(json.unwrap_or(SIGSTORE_PRODUCTION_TRUSTED_ROOT))
        .map_err(|e| Error::TrustedRoot(e.to_string()))
}

/// The statement bytes inside a bundle, without verifying anything. For
/// `show`, and for deciding what to pin before verifying.
pub fn peek_statement(bundle_json: &str) -> Result<Vec<u8>, Error> {
    let bundle = Bundle::from_json(bundle_json).map_err(|e| Error::BundleJson(e.to_string()))?;
    let SignatureContent::DsseEnvelope(envelope) = &bundle.content else {
        return Err(Error::NotDsse);
    };
    if envelope.payload_type != IN_TOTO_PAYLOAD_TYPE {
        return Err(Error::PayloadType(envelope.payload_type.clone()));
    }
    Ok(envelope.payload.as_bytes().to_vec())
}

/// Verify a bundle against what the consumer pinned, requiring a Rekor
/// entry unless `require_log` is off. Returns the signed statement bytes.
///
/// For an identity: the certificate chains to the trusted root and was
/// valid when the log recorded the entry, the entry is in the log, the
/// DSSE signature checks out, and the signer satisfies the policy. For a
/// key: the DSSE signature checks out with that key, and the log entry, if
/// present or required, is verified against the trusted root.
pub fn verify(
    bundle_json: &str,
    trust: &Trust<'_>,
    require_log: bool,
    trusted_root: &TrustedRoot,
) -> Result<BundleVerified, Error> {
    let bundle = Bundle::from_json(bundle_json).map_err(|e| Error::BundleJson(e.to_string()))?;
    let SignatureContent::DsseEnvelope(envelope) = &bundle.content else {
        return Err(Error::NotDsse);
    };
    if envelope.payload_type != IN_TOTO_PAYLOAD_TYPE {
        return Err(Error::PayloadType(envelope.payload_type.clone()));
    }
    let statement = envelope.payload.as_bytes().to_vec();
    // sigstore binds a DSSE bundle to an artifact by subject digest; the
    // statement's own first subject is that artifact. The caller checks
    // the statement's contents and any real files afterwards.
    let parsed: serde_json::Value =
        serde_json::from_slice(&statement).map_err(|e| Error::Payload(e.to_string()))?;
    let first = parsed["subject"][0]["digest"]["sha256"]
        .as_str()
        .ok_or_else(|| Error::Payload("no subject with a sha256".into()))?;
    let digest = Sha256Hash::from_hex(first).map_err(|e| Error::Payload(e.to_string()))?;
    let artifact = Artifact::from_digest(digest);
    let logged = !bundle.verification_material.tlog_entries.is_empty();
    if require_log && !logged {
        return Err(Error::Unlogged);
    }
    let has_certificate = bundle.signing_certificate().is_some();

    match trust {
        Trust::Identity(policy) => {
            if !has_certificate {
                return Err(Error::IdentityPinnedForKey);
            }
            let mut verification = VerificationPolicy::any_identity();
            if !require_log {
                verification = verification.skip_tlog_unsafe();
            }
            if let Some(issuer) = &policy.issuer {
                verification = verification.require_issuer(issuer.clone());
            }
            let result = sigstore_verify::verify(artifact, &bundle, &verification, trusted_root)
                .map_err(|e| Error::Verification(e.to_string()))?;
            let identity = result
                .identity()
                .map(|identity| identity.as_str().to_owned())
                .ok_or_else(|| Error::Verification("certificate has no subject identity".into()))?;
            let issuer = result
                .issuer()
                .map(str::to_owned)
                .ok_or_else(|| Error::Verification("certificate has no issuer".into()))?;
            // A GitHub or GitLab repository's name compares without regard
            // to case, as the forge resolves it, so packslip compares the
            // pinned identity itself rather than sigstore's exact match.
            if let Some(expected) = &policy.identity
                && !crate::forge::same_url(&identity, expected)
            {
                return Err(Error::Verification(format!(
                    "identity mismatch: expected {expected}, got {identity}"
                )));
            }
            if let Some(prefix) = &policy.identity_prefix
                && !crate::forge::identity_has_prefix(&identity, prefix)
            {
                return Err(Error::IdentityPrefix {
                    actual: identity,
                    expected: prefix.clone(),
                });
            }
            Ok(BundleVerified {
                statement,
                signed_by: SignedBy::Identity { identity, issuer },
                integrated_time: result.integrated_time().map(|t| t.as_second()),
            })
        }
        Trust::Key(key) => {
            if has_certificate {
                return Err(Error::KeyPinnedForCertificate);
            }
            let key_id = key_id_hex(&key.key_id);
            // The signature itself, with our own key type.
            let pae = envelope.pae();
            let ok = <[u8; 64]>::try_from(envelope.signature.sig.as_bytes())
                .ok()
                .map(|b| ed25519_dalek::Signature::from_bytes(&b))
                .is_some_and(|sig| ed25519_dalek::Verifier::verify(&key.key, &pae, &sig).is_ok());
            if !ok {
                return Err(Error::BadKeySignature(key_id));
            }
            // The log entry, when there is one: inclusion, checkpoint, and
            // consistency with the envelope, by sigstore's verifier.
            let integrated_time = if logged {
                let der = DerPublicKey::from_bytes(&spki_der(key));
                let result = sigstore_verify::verify(
                    artifact,
                    &bundle,
                    &sigstore_verify::PublicKeyVerificationPolicy::new(der),
                    trusted_root,
                )
                .map_err(|e| Error::Verification(e.to_string()))?;
                result.integrated_time().map(|t| t.as_second())
            } else {
                None
            };
            Ok(BundleVerified {
                statement,
                signed_by: SignedBy::Key { key_id },
                integrated_time,
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn jwt(claims: serde_json::Value) -> String {
        let header = URL_SAFE_NO_PAD.encode(br#"{"alg":"RS256","typ":"JWT"}"#);
        let payload = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&claims).unwrap());
        format!("{header}.{payload}.sig")
    }

    #[test]
    fn github_actions_identity_is_the_workflow_uri() {
        let token = jwt(serde_json::json!({
            "iss": GITHUB_ISSUER,
            "sub": "repo:jdx/mise:ref:refs/tags/v1.0.0",
            "job_workflow_ref": "jdx/mise/.github/workflows/release.yml@refs/tags/v1.0.0",
            "aud": "sigstore", "exp": 4102444800u64,
        }));
        assert_eq!(
            certificate_identity(&token).unwrap(),
            "https://github.com/jdx/mise/.github/workflows/release.yml@refs/tags/v1.0.0"
        );
        let email = jwt(serde_json::json!({
            "iss": "https://accounts.google.com", "sub": "123",
            "email": "me@example.com", "email_verified": true,
            "aud": "sigstore", "exp": 4102444800u64,
        }));
        assert_eq!(certificate_identity(&email).unwrap(), "me@example.com");
        let unverified = jwt(serde_json::json!({
            "iss": "https://x", "sub": "123", "email": "me@example.com",
            "aud": "sigstore", "exp": 4102444800u64,
        }));
        assert_eq!(certificate_identity(&unverified).unwrap(), "123");
        assert!(certificate_identity("garbage").is_err());
    }

    #[test]
    fn forge_projects_imply_a_policy() {
        let p = Policy::for_project("github.com/jdx/mise").unwrap();
        assert_eq!(p.issuer.as_deref(), Some(GITHUB_ISSUER));
        assert_eq!(
            p.identity_prefix.as_deref(),
            Some("https://github.com/jdx/mise/")
        );
        let sub = Policy::for_project("github.com/oxc-project/oxc/oxlint").unwrap();
        assert_eq!(
            sub.identity_prefix.as_deref(),
            Some("https://github.com/oxc-project/oxc/")
        );
        assert!(Policy::for_project("mise.jdx.dev").is_none());
        assert!(Policy::for_project("github.com/jdx").is_none());
        assert!(Policy::for_project("gitlab.com/group/proj").is_some());
        assert_eq!(
            p.describe(),
            "identity under https://github.com/jdx/mise/, issuer https://token.actions.githubusercontent.com"
        );
    }

    #[test]
    fn a_certificate_that_does_not_parse_is_an_error() {
        assert!(matches!(
            SourceRepository::from_certificate(b"not a certificate"),
            Err(Error::Verification(_))
        ));
    }

    #[test]
    fn embedded_trusted_root_parses() {
        trusted_root(None).unwrap();
    }

    #[test]
    #[cfg(feature = "sign")]
    fn signing_waits_for_the_clock_to_reach_the_integrated_time() {
        let bundle =
            Bundle::from_json(include_str!("../tests/fixtures/hk-v2.3.0.sigstore.json")).unwrap();
        let integrated = jiff::Timestamp::from_second(1790452761).unwrap();
        let at = |offset_ms: i64| {
            integrated
                .checked_add(jiff::SignedDuration::from_millis(offset_ms))
                .unwrap()
        };
        // A clock 200 ms behind Rekor's waits out the difference.
        assert_eq!(
            integration_wait(&bundle, at(-200)),
            Some(std::time::Duration::from_millis(200))
        );
        // A clock at or past the integrated time does not wait.
        assert_eq!(integration_wait(&bundle, at(0)), None);
        assert_eq!(integration_wait(&bundle, at(1500)), None);
        // A clock far behind waits only so long, and verification reports it.
        assert_eq!(
            integration_wait(&bundle, at(-60_000)),
            Some(MAX_INTEGRATION_WAIT)
        );
        // An unlogged bundle has nothing to wait for.
        let mut unlogged = bundle.clone();
        unlogged.verification_material.tlog_entries.clear();
        assert_eq!(integration_wait(&unlogged, at(-200)), None);
    }

    #[test]
    #[cfg(feature = "sign")]
    fn key_signed_bundles_round_trip_unlogged() {
        let root = trusted_root(None).unwrap();
        let key = SecretKey::from_seed([7u8; 32]);
        let statement = br#"{"_type":"https://in-toto.io/Statement/v1","subject":[{"name":"a","digest":{"sha256":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"}}],"predicateType":"x","predicate":{}}"#;
        let bundle = sign(
            Signer::Key {
                key: key.clone(),
                log: false,
            },
            statement,
        )
        .unwrap();
        assert!(bundle.contains("\"publicKey\""), "{bundle}");
        assert_eq!(peek_statement(&bundle).unwrap(), statement);
        assert_eq!(source_repository(&bundle).unwrap(), None);
        assert_eq!(deployment_environment(&bundle).unwrap(), None);

        let public = key.public_key();
        let err = verify(&bundle, &Trust::Key(&public), true, &root).unwrap_err();
        assert!(matches!(err, Error::Unlogged), "{err}");
        let ok = verify(&bundle, &Trust::Key(&public), false, &root).unwrap();
        assert_eq!(ok.statement, statement);
        assert_eq!(
            ok.signed_by,
            SignedBy::Key {
                key_id: key_id_hex(&public.key_id)
            }
        );
        assert_eq!(ok.integrated_time, None);

        let other = SecretKey::from_seed([8u8; 32]).public_key();
        let err = verify(&bundle, &Trust::Key(&other), false, &root).unwrap_err();
        assert!(matches!(err, Error::BadKeySignature(_)), "{err}");
        let err = verify(&bundle, &Trust::Identity(&Policy::default()), false, &root).unwrap_err();
        assert!(matches!(err, Error::IdentityPinnedForKey), "{err}");

        let tampered = bundle.replace("\"payload\":\"", "\"payload\":\"e");
        assert!(verify(&tampered, &Trust::Key(&public), false, &root).is_err());
        assert!(matches!(
            verify("nope", &Trust::Key(&public), false, &root).unwrap_err(),
            Error::BundleJson(_)
        ));
    }

    #[test]
    #[cfg(feature = "sign")]
    fn spki_and_hint_are_stable() {
        let key = SecretKey::from_seed([1u8; 32]).public_key();
        let der = spki_der(&key);
        assert_eq!(der.len(), 44);
        assert_eq!(&der[12..], key.key.as_bytes());
        assert_eq!(key_hint(&key).len(), 44);
        assert!(spki_pem(&key).starts_with("-----BEGIN PUBLIC KEY-----\n"));
    }

    #[cfg(feature = "sign")]
    #[test]
    fn public_good_instance_logs_to_rekor_v1() {
        let instance = Instance::public_good().unwrap();
        assert_eq!(instance.fulcio_url(), Some("https://fulcio.sigstore.dev"));
        assert_eq!(instance.rekor_url(), "https://rekor.sigstore.dev");
        assert_eq!(
            instance.tsa_url(),
            Some("https://timestamp.sigstore.dev/api/v1/timestamp")
        );
        assert!(instance.required_fulcio_url().is_ok());
    }

    #[cfg(feature = "sign")]
    #[test]
    fn a_signing_config_picks_its_rekor_v1_log() {
        let endpoint = |url: &str, major: u32| {
            serde_json::json!({
                "url": url,
                "majorApiVersion": major,
                "validFor": {"start": "2020-01-01T00:00:00Z"},
            })
        };
        let config = |rekor: serde_json::Value| {
            serde_json::json!({
                "mediaType": "application/vnd.dev.sigstore.signingconfig.v0.2+json",
                "caUrls": [endpoint("https://fulcio.example.com", 1)],
                "tsaUrls": [endpoint("https://tsa.example.com/api/v1/timestamp", 1)],
                "rekorTlogUrls": rekor,
                "rekorTlogConfig": {"selector": "ANY"},
            })
            .to_string()
        };

        // With both versions listed, packslip still logs to v1.
        let both = config(serde_json::json!([
            endpoint("https://rekor-v2.example.com", 2),
            endpoint("https://rekor.example.com", 1),
        ]));
        let instance = Instance::from_signing_config(&both).unwrap();
        assert_eq!(instance.fulcio_url(), Some("https://fulcio.example.com"));
        assert_eq!(instance.rekor_url(), "https://rekor.example.com");

        // A selector that asks for every log, or for several, still yields
        // the one v1 log a packslip bundle records.
        for selector in [
            serde_json::json!({"selector": "ALL"}),
            serde_json::json!({"selector": "EXACT", "count": 2}),
        ] {
            let mut config: serde_json::Value = serde_json::from_str(&both).unwrap();
            config["rekorTlogConfig"] = selector;
            let instance = Instance::from_signing_config(&config.to_string()).unwrap();
            assert_eq!(instance.rekor_url(), "https://rekor.example.com");
        }

        // A Rekor v1 entry carries its own integrated time, so a TSA is
        // optional; an instance with no Fulcio can still log key signatures.
        let mut bare: serde_json::Value = serde_json::from_str(&both).unwrap();
        bare.as_object_mut().unwrap().remove("tsaUrls");
        let instance = Instance::from_signing_config(&bare.to_string()).unwrap();
        assert_eq!(instance.tsa_url(), None);
        assert!(instance.required_fulcio_url().is_ok());
        bare.as_object_mut().unwrap().remove("caUrls");
        let instance = Instance::from_signing_config(&bare.to_string()).unwrap();
        assert_eq!(instance.fulcio_url(), None);
        assert_eq!(instance.rekor_url(), "https://rekor.example.com");
        assert!(matches!(
            instance.required_fulcio_url(),
            Err(Error::Sign(_))
        ));

        let v2_only = config(serde_json::json!([endpoint(
            "https://rekor-v2.example.com",
            2
        )]));
        assert!(matches!(
            Instance::from_signing_config(&v2_only),
            Err(Error::Sign(_))
        ));
        // GitHub's instance keeps no transparency log.
        assert!(matches!(
            Instance::from_signing_config(sigstore_trust_root::SIGSTORE_GITHUB_SIGNING_CONFIG),
            Err(Error::Sign(_))
        ));
    }

    #[cfg(feature = "sign")]
    #[test]
    fn a_keyless_entry_must_be_integrated_while_the_certificate_is_valid() {
        let not_before: jiff::Timestamp = "2026-09-26T19:59:21Z".parse().unwrap();
        let not_after: jiff::Timestamp = "2026-09-26T20:09:21Z".parse().unwrap();
        let check = |integrated: Option<&str>, timestamped: bool| {
            check_certificate_lifetime(
                integrated.map(|t| t.parse().unwrap()),
                not_before,
                not_after,
                timestamped,
            )
            .map_err(|e| e.to_string())
        };
        check(Some("2026-09-26T20:00:00Z"), true).unwrap();
        check(Some("2026-09-26T20:09:00Z"), false).unwrap();
        for (integrated, timestamped, error) in [
            (None, false, "no integrated time"),
            (
                Some("2026-09-26T19:59:00Z"),
                false,
                "outside the certificate's validity",
            ),
            (
                Some("2026-09-26T20:10:00Z"),
                false,
                "outside the certificate's validity",
            ),
            // The timestamp would come after the certificate expired.
            (
                Some("2026-09-26T20:09:00Z"),
                true,
                "too close to the certificate's expiry",
            ),
        ] {
            let err = check(integrated, timestamped).unwrap_err();
            assert!(err.contains(error), "{integrated:?}: {err}");
        }
    }

    #[cfg(feature = "sign")]
    #[test]
    fn signing_checks_the_declared_signer_of_packslip_statements() {
        use crate::model::{Identity, Scheme};
        const SIGNER: &str =
            "https://github.com/jdx/hk/.github/workflows/release.yml@refs/tags/v2.3.0";
        let bundle =
            Bundle::from_json(include_str!("../tests/fixtures/hk-v2.3.0.sigstore.json")).unwrap();
        let SignatureContent::DsseEnvelope(envelope) = &bundle.content else {
            panic!("not DSSE");
        };
        let release: serde_json::Value =
            serde_json::from_slice(envelope.payload.as_bytes()).unwrap();
        let with = |identity: serde_json::Value| {
            let mut statement = release.clone();
            statement["predicate"]["identity"] = identity;
            statement.to_string().into_bytes()
        };
        let keyless = |key_id: &str, issuer: Option<&str>| Identity {
            scheme: Scheme::SigstoreOidc,
            key_id: key_id.into(),
            issuer: issuer.map(str::to_string),
            pin_workflow: None,
        };
        let certified = keyless(SIGNER, Some(GITHUB_ISSUER));
        let declared = serde_json::json!({
            "scheme": "sigstore-oidc", "key_id": SIGNER, "issuer": GITHUB_ISSUER,
        });
        check_declared_signer(&with(declared.clone()), &certified).unwrap();

        let refused = |identity: serde_json::Value, signer: &Identity| {
            check_declared_signer(&with(identity), signer)
                .unwrap_err()
                .to_string()
        };
        // The token's subject, which a private Fulcio need not certify.
        let mut guessed = declared.clone();
        guessed["key_id"] = "repo:jdx/hk:ref:refs/tags/v2.3.0".into();
        assert!(refused(guessed, &certified).contains("declares signer"));
        let mut other_issuer = declared.clone();
        other_issuer["issuer"] = "https://token.example.com".into();
        assert!(refused(other_issuer, &certified).contains("declares issuer"));
        // Consumers could not read a keyless identity without its issuer.
        let mut no_issuer = declared.clone();
        no_issuer.as_object_mut().unwrap().remove("issuer");
        assert!(refused(no_issuer, &certified).contains("needs an issuer"));
        // Nor accept the certificate's identity declared as a key.
        let mut as_key = declared.clone();
        as_key["scheme"] = "sigstore-key".into();
        as_key.as_object_mut().unwrap().remove("issuer");
        assert!(refused(as_key, &certified).contains("declares signer"));

        // A key signer is held to its key id, in either case.
        let key = Identity {
            scheme: Scheme::SigstoreKey,
            key_id: "5A0A0B8B9C6D7E1F".into(),
            issuer: None,
            pin_workflow: None,
        };
        let keyed = serde_json::json!({"scheme": "sigstore-key", "key_id": "5a0a0b8b9c6d7e1f"});
        check_declared_signer(&with(keyed.clone()), &key).unwrap();
        let mut other_key = keyed;
        other_key["key_id"] = "0000000000000000".into();
        assert!(refused(other_key, &key).contains("declares signer"));

        // Another predicate declares no packslip signer.
        let slsa = serde_json::json!({
            "_type": "https://in-toto.io/Statement/v1",
            "subject": [{"name": "a", "digest": {"sha256": "00"}}],
            "predicateType": "https://slsa.dev/provenance/v1",
            "predicate": {"buildDefinition": {}},
        });
        check_declared_signer(slsa.to_string().as_bytes(), &certified).unwrap();
    }
}
