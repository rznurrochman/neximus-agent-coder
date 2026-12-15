//! The OpenVPN PKI, made here with the openssl crate (no easy-rsa): a CA, a server certificate, client
//! certificates (EC P-256 or RSA-3072, a validity in days), a tls-crypt key (a 2048-bit OpenVPN static key) and a
//! CRL of the revoked clients. Keys are PKCS#8 PEM; the caller keeps them encrypted (crate::secrets).
use crate::os::posix::libc;
use foreign_types::ForeignType;
use openssl::asn1::{Asn1Integer, Asn1Time};
use openssl::bn::{BigNum, MsbOption};
use openssl::ec::{EcGroup, EcKey};
use openssl::hash::MessageDigest;
use openssl::nid::Nid;
use openssl::pkey::{PKey, Private};
use openssl::rsa::Rsa;
use openssl::stack::Stack;
use openssl::x509::extension::{AuthorityKeyIdentifier, BasicConstraints, ExtendedKeyUsage, KeyUsage, SubjectAlternativeName, SubjectKeyIdentifier};
use openssl::x509::store::X509StoreBuilder;
use openssl::x509::{X509Builder, X509Crl, X509CrlBuilder, X509Extension, X509NameBuilder, X509Revoked, X509StoreContext, X509};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyKind {
    /// EC P-256 (prime256v1): small, fast
    Ec,
    /// RSA 3072
    Rsa,
}

impl KeyKind {
    pub fn key(self) -> &'static str {
        match self {
            KeyKind::Ec => "ec",
            KeyKind::Rsa => "rsa",
        }
    }
    pub fn from_key(k: &str) -> KeyKind {
        if k == "rsa" { KeyKind::Rsa } else { KeyKind::Ec }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Server,
    Client,
}

fn e(err: openssl::error::ErrorStack) -> String {
    format!("OpenSSL: {err}")
}

pub fn new_key(kind: KeyKind) -> Result<PKey<Private>, String> {
    match kind {
        KeyKind::Ec => {
            let group = EcGroup::from_curve_name(Nid::X9_62_PRIME256V1).map_err(e)?;
            PKey::from_ec_key(EcKey::generate(&group).map_err(e)?).map_err(e)
        }
        KeyKind::Rsa => PKey::from_rsa(Rsa::generate(3072).map_err(e)?).map_err(e),
    }
}

fn pem_string(b: Vec<u8>) -> String {
    String::from_utf8_lossy(&b).into_owned()
}

fn key_pem(k: &PKey<Private>) -> Result<String, String> {
    k.private_key_to_pem_pkcs8().map(pem_string).map_err(e)
}

pub fn load_key(pem: &str) -> Result<PKey<Private>, String> {
    PKey::private_key_from_pem(pem.as_bytes()).map_err(e)
}

pub fn load_cert(pem: &str) -> Result<X509, String> {
    X509::from_pem(pem.as_bytes()).map_err(e)
}

/// A random positive 128-bit serial, as hex.
fn serial() -> Result<BigNum, String> {
    let mut bn = BigNum::new().map_err(e)?;
    bn.rand(127, MsbOption::MAYBE_ZERO, false).map_err(e)?;
    bn.add_word(1).map_err(e)?;
    Ok(bn)
}

fn name(cn: &str) -> Result<openssl::x509::X509Name, String> {
    let mut b = X509NameBuilder::new().map_err(e)?;
    b.append_entry_by_nid(Nid::COMMONNAME, cn).map_err(e)?;
    Ok(b.build())
}

/// A certificate and its key, PEM.
#[derive(Clone, Debug)]
pub struct Issued {
    pub cert: String,
    pub key: String,
    /// upper-case hex, as `openssl x509 -serial` prints it
    pub serial: String,
    /// the end of validity (Unix seconds)
    pub not_after: i64,
}

fn days_secs(days: u32) -> i64 {
    days as i64 * 86400
}

/// A self-signed CA (basicConstraints CA:TRUE, keyCertSign + cRLSign).
pub fn new_ca(cn: &str, kind: KeyKind, days: u32) -> Result<Issued, String> {
    let key = new_key(kind)?;
    let mut b = X509Builder::new().map_err(e)?;
    b.set_version(2).map_err(e)?;
    let sn = serial()?;
    b.set_serial_number(&*Asn1Integer::from_bn(&sn).map_err(e)?).map_err(e)?;
    let n = name(cn)?;
    b.set_subject_name(&n).map_err(e)?;
    b.set_issuer_name(&n).map_err(e)?;
    b.set_pubkey(&key).map_err(e)?;
    b.set_not_before(&*Asn1Time::days_from_now(0).map_err(e)?).map_err(e)?;
    b.set_not_after(&*Asn1Time::days_from_now(days).map_err(e)?).map_err(e)?;
    b.append_extension(BasicConstraints::new().critical().ca().build().map_err(e)?).map_err(e)?;
    b.append_extension(KeyUsage::new().critical().key_cert_sign().crl_sign().build().map_err(e)?).map_err(e)?;
    let ski = SubjectKeyIdentifier::new().build(&b.x509v3_context(None, None)).map_err(e)?;
    b.append_extension(ski).map_err(e)?;
    b.sign(&key, MessageDigest::sha256()).map_err(e)?;
    let cert = b.build();
    Ok(Issued { cert: pem_string(cert.to_pem().map_err(e)?), key: key_pem(&key)?, serial: serial_hex(&cert), not_after: super::now_ms() / 1000 + days_secs(days) })
}

/// A server or client certificate signed by the CA (the extensions easy-rsa gives them, so that
/// `remote-cert-tls server|client` accepts them).
pub fn issue(ca_cert: &str, ca_key: &str, cn: &str, role: Role, kind: KeyKind, days: u32) -> Result<Issued, String> {
    let ca = load_cert(ca_cert)?;
    let ca_k = load_key(ca_key)?;
    let key = new_key(kind)?;
    let mut b = X509Builder::new().map_err(e)?;
    b.set_version(2).map_err(e)?;
    let sn = serial()?;
    b.set_serial_number(&*Asn1Integer::from_bn(&sn).map_err(e)?).map_err(e)?;
    b.set_subject_name(&*name(cn)?).map_err(e)?;
    b.set_issuer_name(ca.subject_name()).map_err(e)?;
    b.set_pubkey(&key).map_err(e)?;
    b.set_not_before(&*Asn1Time::days_from_now(0).map_err(e)?).map_err(e)?;
    b.set_not_after(&*Asn1Time::days_from_now(days).map_err(e)?).map_err(e)?;
    b.append_extension(BasicConstraints::new().build().map_err(e)?).map_err(e)?;
    let ski = SubjectKeyIdentifier::new().build(&b.x509v3_context(Some(&ca), None)).map_err(e)?;
    b.append_extension(ski).map_err(e)?;
    let aki = AuthorityKeyIdentifier::new().keyid(false).issuer(false).build(&b.x509v3_context(Some(&ca), None)).map_err(e)?;
    b.append_extension(aki).map_err(e)?;
    match role {
        Role::Server => {
            b.append_extension(KeyUsage::new().digital_signature().key_encipherment().build().map_err(e)?).map_err(e)?;
            b.append_extension(ExtendedKeyUsage::new().server_auth().build().map_err(e)?).map_err(e)?;
            let san = SubjectAlternativeName::new().dns(cn).build(&b.x509v3_context(Some(&ca), None)).map_err(e)?;
            b.append_extension(san).map_err(e)?;
        }
        Role::Client => {
            b.append_extension(KeyUsage::new().digital_signature().build().map_err(e)?).map_err(e)?;
            b.append_extension(ExtendedKeyUsage::new().client_auth().build().map_err(e)?).map_err(e)?;
        }
    }
    b.sign(&ca_k, MessageDigest::sha256()).map_err(e)?;
    let cert = b.build();
    Ok(Issued { cert: pem_string(cert.to_pem().map_err(e)?), key: key_pem(&key)?, serial: serial_hex(&cert), not_after: super::now_ms() / 1000 + days_secs(days) })
}

pub fn serial_hex(cert: &X509) -> String {
    cert.serial_number().to_bn().ok().and_then(|b| b.to_hex_str().ok()).map(|s| s.to_string()).unwrap_or_default()
}

/// The CN of a certificate.
#[allow(deprecated)]
pub fn common_name(cert_pem: &str) -> String {
    load_cert(cert_pem)
        .ok()
        .and_then(|c| c.subject_name().entries_by_nid(Nid::COMMONNAME).next().and_then(|x| x.data().as_utf8().ok().map(|u| u.to_string())))
        .unwrap_or_default()
}

/// The end of validity of a certificate, as OpenSSL prints it ("Nov 16 10:00:00 2027 GMT").
pub fn not_after(cert_pem: &str) -> String {
    load_cert(cert_pem).map(|c| c.not_after().to_string()).unwrap_or_default()
}

/// Days until the certificate expires (negative: expired).
pub fn days_left(cert_pem: &str) -> Option<i32> {
    let c = load_cert(cert_pem).ok()?;
    let now = Asn1Time::days_from_now(0).ok()?;
    now.diff(c.not_after()).ok().map(|d| d.days)
}

/// Checks that `cert` was signed by `ca` (and is within its validity).
pub fn verify(ca_pem: &str, cert_pem: &str) -> Result<bool, String> {
    let ca = load_cert(ca_pem)?;
    let cert = load_cert(cert_pem)?;
    let mut sb = X509StoreBuilder::new().map_err(e)?;
    sb.add_cert(ca).map_err(e)?;
    let store = sb.build();
    let chain = Stack::new().map_err(e)?;
    let mut ctx = X509StoreContext::new().map_err(e)?;
    ctx.init(&store, &cert, &chain, |c| c.verify_cert()).map_err(e)
}

// ---------- tls-crypt ----------

const KEY_BEGIN: &str = "-----BEGIN OpenVPN Static key V1-----";
const KEY_END: &str = "-----END OpenVPN Static key V1-----";

/// A 2048-bit OpenVPN static key, in the format of `openvpn --genkey tls-crypt`.
pub fn tls_crypt_key() -> String {
    format_static_key(&super::random(256))
}

pub fn format_static_key(bytes: &[u8]) -> String {
    let mut out = String::from("#\n# 2048 bit OpenVPN static key\n#\n");
    out.push_str(KEY_BEGIN);
    out.push('\n');
    for chunk in bytes.chunks(16) {
        out.push_str(&super::hex(chunk));
        out.push('\n');
    }
    out.push_str(KEY_END);
    out.push('\n');
    out
}

/// The 256 bytes of a static key file.
pub fn parse_static_key(text: &str) -> Result<Vec<u8>, String> {
    let start = text.find(KEY_BEGIN).ok_or("No OpenVPN static key in the text.")? + KEY_BEGIN.len();
    let end = text.find(KEY_END).ok_or("The static key is not closed.")?;
    let hexs: String = text[start..end].chars().filter(|c| !c.is_whitespace()).collect();
    if hexs.len() != 512 || !hexs.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err("The static key is not 256 bytes of hex.".into());
    }
    Ok((0..256).map(|i| u8::from_str_radix(&hexs[i * 2..i * 2 + 2], 16).unwrap_or(0)).collect())
}

// ---------- CRL ----------

fn der_integer(n: u64) -> Vec<u8> {
    let mut bytes: Vec<u8> = n.to_be_bytes().iter().copied().skip_while(|b| *b == 0).collect();
    if bytes.is_empty() {
        bytes.push(0);
    }
    if bytes[0] & 0x80 != 0 {
        bytes.insert(0, 0);
    }
    let mut out = vec![0x02, bytes.len() as u8];
    out.extend(bytes);
    out
}

fn revoked(serial_hex: &str, when_unix: i64) -> Result<X509Revoked, String> {
    let bn = BigNum::from_hex_str(serial_hex).map_err(e)?;
    let sn = Asn1Integer::from_bn(&bn).map_err(e)?;
    let t = Asn1Time::from_unix(when_unix as libc::time_t).map_err(e)?;
    unsafe {
        let r = openssl_sys::X509_REVOKED_new();
        if r.is_null() {
            return Err("OpenSSL: X509_REVOKED_new failed".into());
        }
        let revoked = X509Revoked::from_ptr(r);
        if openssl_sys::X509_REVOKED_set_serialNumber(r, sn.as_ptr()) != 1 || openssl_sys::X509_REVOKED_set_revocationDate(r, t.as_ptr()) != 1 {
            return Err("OpenSSL: could not fill a revoked entry".into());
        }
        Ok(revoked)
    }
}

/// A CRL signed by the CA: the revoked serials (hex, revocation time), its number, valid `days`.
pub fn crl(ca_cert: &str, ca_key: &str, revoked_list: &[(String, i64)], number: u64, days: u32) -> Result<String, String> {
    let ca = load_cert(ca_cert)?;
    let key = load_key(ca_key)?;
    let mut b = X509CrlBuilder::new().map_err(e)?;
    b.set_issuer_name(ca.subject_name()).map_err(e)?;
    b.set_last_update(&*Asn1Time::days_from_now(0).map_err(e)?).map_err(e)?;
    b.set_next_update(&*Asn1Time::days_from_now(days).map_err(e)?).map_err(e)?;
    // authorityKeyIdentifier: SEQUENCE { [0] keyIdentifier } with the CA's subject key id
    let keyid = ca.subject_key_id().map(|k| k.as_slice().to_vec()).ok_or("The CA has no subject key identifier.")?;
    let mut inner = vec![0x80, keyid.len() as u8];
    inner.extend(&keyid);
    let mut aki = vec![0x30, inner.len() as u8];
    aki.extend(inner);
    let aki_obj = openssl::asn1::Asn1Object::from_str("2.5.29.35").map_err(e)?;
    b.append_extension(X509Extension::new_from_der(&aki_obj, false, &*openssl::asn1::Asn1OctetString::new_from_bytes(&aki).map_err(e)?).map_err(e)?).map_err(e)?;
    let num_obj = openssl::asn1::Asn1Object::from_str("2.5.29.20").map_err(e)?;
    b.append_extension(X509Extension::new_from_der(&num_obj, false, &*openssl::asn1::Asn1OctetString::new_from_bytes(&der_integer(number)).map_err(e)?).map_err(e)?).map_err(e)?;
    for (sn, when) in revoked_list {
        b.add_revoked(revoked(sn, *when)?).map_err(e)?;
    }
    if !revoked_list.is_empty() {
        b.sort().map_err(e)?;
    }
    b.sign(&key, MessageDigest::sha256()).map_err(e)?;
    let c = b.build().map_err(e)?;
    Ok(pem_string(c.to_pem().map_err(e)?))
}

/// The serials (upper-case hex) a CRL lists, after checking that the CA signed it.
pub fn crl_serials(ca_cert: &str, crl_pem: &str) -> Result<Vec<String>, String> {
    let ca = load_cert(ca_cert)?;
    let c = X509Crl::from_pem(crl_pem.as_bytes()).map_err(e)?;
    let pk = ca.public_key().map_err(e)?;
    if !c.verify(&pk).map_err(e)? {
        return Err("The CRL is not signed by this CA.".into());
    }
    Ok(c.get_revoked().map(|list| list.iter().filter_map(|r| r.serial_number().to_bn().ok().and_then(|b| b.to_hex_str().ok()).map(|s| s.to_string())).collect()).unwrap_or_default())
}
