//! Android APK preview: application name, package, version and signing certificates.
//!
//! Uses `apk-info-axml` for AXML (binary XML) and ARSC (resource table) parsing, and
//! `apk-info-zip` for ZIP entry reading and APK Signing Block v1/v2/v3/v3.1/v3.2
//! certificate extraction. No cryptographic signature verification is performed.
//!
//! Only `.apk` files are supported; `.xapk`, `.apkm`, `.apks` and `.aab` containers
//! are out of scope.

use std::io::{Read, Seek};

use apk_info_zip::CertificateInfo;
use thiserror::Error;

const MAX_MANIFEST_UNCOMPRESSED: u64 = 2 * 1024 * 1024;
const MAX_MANIFEST_COMPRESSED: u64 = 256 * 1024;
const MAX_ARSC_UNCOMPRESSED: u64 = 16 * 1024 * 1024;
const MAX_ARSC_COMPRESSED: u64 = 1024 * 1024;

/// Error returned when an APK file can't be read or parsed.
#[derive(Debug, Error)]
pub enum ApkError {
    /// The file is not a valid ZIP archive.
    #[error("not a valid APK")]
    NotApk,
    /// The `AndroidManifest.xml` entry is missing or too large to parse.
    #[error("manifest missing or too large")]
    ManifestUnavailable,
    /// The manifest could not be parsed as AXML.
    #[error("manifest parse failed")]
    ManifestParseFailed,
}

/// Signature scheme detected in the APK.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ApkSignatureScheme {
    /// The original JAR signing scheme.
    V1,
    /// The APK v2 signature block.
    V2,
    /// The APK v3 signature block.
    V3,
    /// The APK v3.1 signature block.
    V31,
    /// The APK v3.2 signature block.
    V32,
}

impl ApkSignatureScheme {
    /// The short display name shown in the UI ("v1", "v2", ...).
    pub fn label(self) -> &'static str {
        match self {
            Self::V1 => "v1",
            Self::V2 => "v2",
            Self::V3 => "v3",
            Self::V31 => "v3.1",
            Self::V32 => "v3.2",
        }
    }
}

/// A signing certificate extracted from the APK's signature blocks.
#[derive(Debug, Clone)]
pub struct ApkCertificate {
    /// The X.509 subject (who signed the APK).
    pub subject: String,
    /// The X.509 issuer.
    pub issuer: String,
    /// Validity start (as formatted by the parser).
    pub valid_from: String,
    /// Validity end.
    pub valid_until: String,
    /// Signature algorithm (e.g. "SHA256WITHRSA").
    pub algorithm: String,
    /// SHA-256 fingerprint of the certificate DER, lowercase hex without separators.
    pub sha256_fingerprint: String,
}

/// One signing scheme and its certificates.
#[derive(Debug, Clone)]
pub struct ApkSignature {
    /// Which scheme this signature block uses.
    pub scheme: ApkSignatureScheme,
    /// The certificates in this signature block.
    pub certificates: Vec<ApkCertificate>,
}

/// Everything Arke shows for an APK file.
#[derive(Debug, Clone)]
pub struct ApkInfo {
    /// The application's display name (`android:label`), falling back to the package name
    /// when the label is missing or an unresolvable resource reference.
    pub application_name: Option<String>,
    /// The manifest's `package` attribute.
    pub package_name: Option<String>,
    /// The manifest's `versionName` attribute, when it is a plain string.
    pub version_name: Option<String>,
    /// The manifest's `versionCode` attribute.
    pub version_code: Option<String>,
    /// Signing schemes and their certificates, in the order detected.
    pub signatures: Vec<ApkSignature>,
}

/// Whether the file name's extension is `.apk`.
pub fn is_apk(name: &str) -> bool {
    name.rsplit_once('.')
        .is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("apk"))
}

/// Reads APK metadata from a seekable reader.
///
/// The reader is consumed by `apk_info_zip::ZipEntry`. When `AndroidManifest.xml` is
/// missing or unreadable, [`ApkError::ManifestUnavailable`] or
/// [`ApkError::ManifestParseFailed`] is returned. When `resources.arsc` is missing or
/// corrupt the application name falls back to the package name. Signature blocks that
/// fail to parse are skipped, not fatal.
pub fn read_apk(reader: impl Read + Seek + Send + 'static) -> Result<ApkInfo, ApkError> {
    use apk_info_axml::{ARSC, AXML};
    use apk_info_zip::{Signature, ZipEntry};

    let zip = ZipEntry::from_reader(reader).map_err(|_| ApkError::NotApk)?;

    let manifest_bytes = read_entry(
        &zip,
        "AndroidManifest.xml",
        MAX_MANIFEST_UNCOMPRESSED,
        MAX_MANIFEST_COMPRESSED,
    )
    .ok_or(ApkError::ManifestUnavailable)?;

    let arsc = read_entry(&zip, "resources.arsc", MAX_ARSC_UNCOMPRESSED, MAX_ARSC_COMPRESSED)
        .and_then(|bytes| {
            let mut slice = &bytes[..];
            ARSC::new(&mut slice).ok()
        });

    let mut manifest_slice = &manifest_bytes[..];
    let axml =
        AXML::new(&mut manifest_slice, arsc.as_ref()).map_err(|_| ApkError::ManifestParseFailed)?;

    let package = axml.get_attribute_value("manifest", "package", arsc.as_ref());
    let version_code = axml.get_attribute_value("manifest", "versionCode", arsc.as_ref());
    let version_name = axml
        .get_attribute_value("manifest", "versionName", arsc.as_ref())
        .filter(|v| !v.starts_with('@'));

    let raw_label = axml.get_attribute_value("application", "label", arsc.as_ref());
    let application_name = raw_label.filter(|l| !l.starts_with('@')).or(package.clone());

    let mut signatures = Vec::new();

    if let Ok(Some(Signature::V1(certs))) = zip.get_signature_v1() {
        signatures.push(ApkSignature {
            scheme: ApkSignatureScheme::V1,
            certificates: certs.into_iter().map(map_cert).collect(),
        });
    }

    if let Ok(other) = zip.get_signatures_other() {
        for sig in other {
            let (scheme, certs) = match sig {
                Signature::V2(c) => (Some(ApkSignatureScheme::V2), Some(c)),
                Signature::V3(c) => (Some(ApkSignatureScheme::V3), Some(c)),
                Signature::V31(c) => (Some(ApkSignatureScheme::V31), Some(c)),
                Signature::V32(c) => (Some(ApkSignatureScheme::V32), Some(c)),
                _ => (None, None),
            };
            if let (Some(scheme), Some(certs)) = (scheme, certs) {
                signatures.push(ApkSignature {
                    scheme,
                    certificates: certs.into_iter().map(map_cert).collect(),
                });
            }
        }
    }

    Ok(ApkInfo {
        application_name,
        package_name: package,
        version_name,
        version_code,
        signatures,
    })
}

fn read_entry(
    zip: &apk_info_zip::ZipEntry,
    name: &str,
    max_uncompressed: u64,
    max_compressed: u64,
) -> Option<Vec<u8>> {
    let info = zip.entry_info(name)?;
    if info.uncompressed_size > max_uncompressed || info.compressed_size > max_compressed {
        return None;
    }
    zip.read(name).ok().map(|(bytes, _)| bytes)
}

fn map_cert(c: CertificateInfo) -> ApkCertificate {
    ApkCertificate {
        subject: c.subject,
        issuer: c.issuer,
        valid_from: c.valid_from,
        valid_until: c.valid_until,
        algorithm: c.signature_type,
        sha256_fingerprint: c.sha256_fingerprint,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn make_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        for (name, data) in entries {
            writer
                .start_file(*name, zip::write::SimpleFileOptions::default())
                .unwrap();
            writer.write_all(data).unwrap();
        }
        writer.finish().unwrap().into_inner()
    }

    #[test]
    fn is_apk_matches_extension() {
        assert!(is_apk("app.apk"));
        assert!(is_apk("app.APK"));
        assert!(is_apk("my-app-v2.apk"));
        assert!(!is_apk("app.zip"));
        assert!(!is_apk("app"));
        assert!(!is_apk("app.xapk"));
        assert!(!is_apk("app.apkm"));
    }

    #[test]
    fn non_zip_is_not_apk() {
        let result = read_apk(Cursor::new(b"hello world".to_vec()));
        assert!(matches!(result, Err(ApkError::NotApk)));
    }

    #[test]
    fn zip_without_manifest() {
        let data = make_zip(&[("dummy.txt", b"x")]);
        let result = read_apk(Cursor::new(data));
        assert!(matches!(result, Err(ApkError::ManifestUnavailable)));
    }

    #[test]
    fn text_manifest_fails_axml_parse() {
        let manifest = br#"<?xml version="1.0" encoding="utf-8"?>
<manifest package="com.example.app"><application android:label="Test"/></manifest>"#;
        let data = make_zip(&[("AndroidManifest.xml", manifest)]);
        let result = read_apk(Cursor::new(data));
        assert!(matches!(result, Err(ApkError::ManifestParseFailed)));
    }
}
