//! The root a camera is given, and the one certificate it signs.
//!
//! The root's key signs the server's certificate and is then forgotten, so nothing else can ever be signed with it.
//! Whoever holds the server's key can only speak as [`NAME`], and only to a camera that was given this root.

use rcgen::{
    BasicConstraints, CertificateParams, DnType, ExtendedKeyUsagePurpose, GeneralSubtree, IsCa,
    Issuer, KeyPair, KeyUsagePurpose, NameConstraints, PKCS_RSA_SHA256, RsaKeySize, SerialNumber,
};
use time::{Duration, OffsetDateTime};

use crate::NAME;

/// PEM, all of it.
pub struct Made {
    /// For the camera. It can vouch only for names under `frame.io`.
    pub root: String,
    /// The same root without that limit, for a camera that does not understand it. The server's certificate is signed
    /// by either.
    pub unlimited_root: String,
    /// The server's.
    pub certificate: String,
    pub key: String,
}

/// A root and a certificate for [`NAME`], good for ten years. RSA throughout, which every camera's firmware knows.
pub fn make() -> Result<Made, rcgen::Error> {
    // A camera keeps local time without a time zone, and may be set wrong.
    let from = OffsetDateTime::now_utc() - Duration::days(30);
    let until = from + Duration::days(3650);
    let params = |name: &str| {
        let mut params = CertificateParams::default();
        params.distinguished_name.push(DnType::CommonName, name);
        params.not_before = from;
        params.not_after = until;
        // Positive, whatever its first bit.
        let mut serial = rand::random::<[u8; 16]>();
        serial[0] = serial[0] & 0x7f | 0x40;
        params.serial_number = Some(SerialNumber::from_slice(&serial));
        params
    };

    let root_key = KeyPair::generate_rsa_for(&PKCS_RSA_SHA256, RsaKeySize::_2048)?;
    // Told apart by name, so a camera holding another one says that it does not know this one.
    let name = format!("Camera root {}", crate::hex(&rand::random::<[u8; 3]>()));
    let mut unlimited = params(&name);
    unlimited.is_ca = IsCa::Ca(BasicConstraints::Constrained(0));
    unlimited.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
    let mut limited = unlimited.clone();
    limited.serial_number = params("").serial_number;
    limited.name_constraints = Some(NameConstraints {
        permitted_subtrees: vec![GeneralSubtree::DnsName("frame.io".into())],
        excluded_subtrees: Vec::new(),
    });

    let key = KeyPair::generate_rsa_for(&PKCS_RSA_SHA256, RsaKeySize::_2048)?;
    let mut server = params(NAME);
    server.subject_alt_names = CertificateParams::new([NAME.to_string()])?.subject_alt_names;
    server.is_ca = IsCa::ExplicitNoCa;
    server.key_usages = vec![
        KeyUsagePurpose::DigitalSignature,
        KeyUsagePurpose::KeyEncipherment,
    ];
    server.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
    server.use_authority_key_identifier_extension = true;

    Ok(Made {
        root: limited.self_signed(&root_key)?.pem(),
        unlimited_root: unlimited.self_signed(&root_key)?.pem(),
        certificate: server
            .signed_by(&key, &Issuer::from_params(&unlimited, &root_key))?
            .pem(),
        key: key.serialize_pem(),
    })
}
