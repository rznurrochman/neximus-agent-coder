//! SCRAM-SHA-1 and SCRAM-SHA-256 (RFC 5802 / 7677) as MongoDB uses them: the client's messages and the check of
//! the server's signature. MongoDB's SHA-1 variant hashes the password first (md5 of "user:mongo:password");
//! SHA-256 runs SASLprep on it.
use base64::Engine;
use openssl::hash::MessageDigest;
use openssl::pkey::PKey;
use openssl::sign::Signer;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mech {
    Sha1,
    Sha256,
}

impl Mech {
    pub fn name(self) -> &'static str {
        match self {
            Mech::Sha1 => "SCRAM-SHA-1",
            Mech::Sha256 => "SCRAM-SHA-256",
        }
    }
    pub fn md(self) -> MessageDigest {
        match self {
            Mech::Sha1 => MessageDigest::sha1(),
            Mech::Sha256 => MessageDigest::sha256(),
        }
    }
    pub fn hash(self, b: &[u8]) -> Vec<u8> {
        match self {
            Mech::Sha1 => openssl::sha::sha1(b).to_vec(),
            Mech::Sha256 => openssl::sha::sha256(b).to_vec(),
        }
    }
}

fn b64(b: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(b)
}

pub fn hmac(m: Mech, key: &[u8], data: &[u8]) -> Result<Vec<u8>, String> {
    let k = PKey::hmac(key).map_err(|e| e.to_string())?;
    let mut s = Signer::new(m.md(), &k).map_err(|e| e.to_string())?;
    s.update(data).map_err(|e| e.to_string())?;
    s.sign_to_vec().map_err(|e| e.to_string())
}

/// The password as the mechanism takes it.
pub fn prepare_password(m: Mech, user: &str, password: &str) -> Result<String, String> {
    match m {
        Mech::Sha1 => {
            use md5::Digest;
            let d = md5::Md5::digest(format!("{user}:mongo:{password}").as_bytes());
            Ok(d.iter().map(|b| format!("{b:02x}")).collect())
        }
        Mech::Sha256 => stringprep::saslprep(password).map(|s| s.into_owned()).map_err(|_| "The password has characters SCRAM-SHA-256 does not allow.".to_string()),
    }
}

fn sasl_name(u: &str) -> String {
    u.replace('=', "=3D").replace(',', "=2C")
}

pub fn nonce() -> String {
    let mut b = [0u8; 24];
    let _ = openssl::rand::rand_bytes(&mut b);
    b64(&b)
}

/// One conversation.
pub struct Scram {
    pub mech: Mech,
    password: String,
    nonce: String,
    first_bare: String,
    server_signature: Vec<u8>,
}

impl Scram {
    /// `password`: already prepared (see prepare_password).
    pub fn new(mech: Mech, user: &str, password: &str, nonce: &str) -> Scram {
        Scram { mech, password: password.to_string(), nonce: nonce.to_string(), first_bare: format!("n={},r={nonce}", sasl_name(user)), server_signature: Vec::new() }
    }

    pub fn client_first(&self) -> String {
        format!("n,,{}", self.first_bare)
    }

    /// The client's final message for the server's first one.
    pub fn client_final(&mut self, server_first: &str) -> Result<String, String> {
        let field = |k: &str| server_first.split(',').find_map(|p| p.strip_prefix(&format!("{k}="))).map(String::from);
        let r = field("r").ok_or("The server's SCRAM message has no nonce.")?;
        if !r.starts_with(&self.nonce) {
            return Err("The server's SCRAM nonce does not start with ours.".into());
        }
        let salt = base64::engine::general_purpose::STANDARD.decode(field("s").ok_or("The server's SCRAM message has no salt.")?).map_err(|_| "Bad SCRAM salt.")?;
        let iterations: usize = field("i").and_then(|i| i.parse().ok()).ok_or("The server's SCRAM message has no iteration count.")?;
        if iterations < 4096 && self.mech == Mech::Sha256 {
            // MongoDB never uses fewer; a lower count means something is wrong
            return Err("The server asked for too few SCRAM iterations.".into());
        }
        let mut salted = vec![0u8; if self.mech == Mech::Sha1 { 20 } else { 32 }];
        openssl::pkcs5::pbkdf2_hmac(self.password.as_bytes(), &salt, iterations, self.mech.md(), &mut salted).map_err(|e| e.to_string())?;
        let client_key = hmac(self.mech, &salted, b"Client Key")?;
        let stored = self.mech.hash(&client_key);
        let without_proof = format!("c=biws,r={r}");
        let auth_message = format!("{},{server_first},{without_proof}", self.first_bare);
        let sig = hmac(self.mech, &stored, auth_message.as_bytes())?;
        let proof: Vec<u8> = client_key.iter().zip(sig.iter()).map(|(a, b)| a ^ b).collect();
        let server_key = hmac(self.mech, &salted, b"Server Key")?;
        self.server_signature = hmac(self.mech, &server_key, auth_message.as_bytes())?;
        Ok(format!("{without_proof},p={}", b64(&proof)))
    }

    /// Checks the server's final message (v=signature).
    pub fn verify(&self, server_final: &str) -> Result<(), String> {
        if let Some(e) = server_final.split(',').find_map(|p| p.strip_prefix("e=")) {
            return Err(format!("Authentication failed: {e}"));
        }
        let v = server_final.split(',').find_map(|p| p.strip_prefix("v=")).ok_or("The server's last SCRAM message has no signature.")?;
        if v != b64(&self.server_signature) {
            return Err("The server's SCRAM signature is wrong: this is not the server you think.".into());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rfc5802_sha1() {
        let mut s = Scram::new(Mech::Sha1, "user", "pencil", "fyko+d2lbbFgONRv9qkxdawL");
        assert_eq!(s.client_first(), "n,,n=user,r=fyko+d2lbbFgONRv9qkxdawL");
        let f = s.client_final("r=fyko+d2lbbFgONRv9qkxdawL3rfcNHYJY1ZVvWVs7j,s=QSXCR+Q6sek8bf92,i=4096").unwrap();
        assert_eq!(f, "c=biws,r=fyko+d2lbbFgONRv9qkxdawL3rfcNHYJY1ZVvWVs7j,p=v0X8v3Bz2T0CJGbJQyF0X+HI4Ts=");
        s.verify("v=rmF9pqV8S7suAoZWja4dJRkFsKQ=").unwrap();
        assert!(s.verify("v=AAAA").is_err());
    }

    #[test]
    fn rfc7677_sha256() {
        let mut s = Scram::new(Mech::Sha256, "user", "pencil", "rOprNGfwEbeRWgbNEkqO");
        let f = s.client_final("r=rOprNGfwEbeRWgbNEkqO%hvYDpWUa2RaTCAfuxFIlj)hNlF$k0,s=W22ZaJ0SNY7soEsUEjb6gQ==,i=4096").unwrap();
        assert_eq!(f, "c=biws,r=rOprNGfwEbeRWgbNEkqO%hvYDpWUa2RaTCAfuxFIlj)hNlF$k0,p=dHzbZapWIk4jUhN+Ute9ytag9zjfMHgsqmmiz7AndVQ=");
        s.verify("v=6rriTRBi23WpRR/wtup+mMhUZUn/dB5nLTJRsjl95G4=").unwrap();
        assert!(s.client_final("r=other,s=AAAA,i=4096").is_err());
    }

    #[test]
    fn mongo_passwords() {
        // the MongoDB SHA-1 form: md5("user:mongo:pencil")
        assert_eq!(prepare_password(Mech::Sha1, "user", "pencil").unwrap(), "1c33006ec1ffd90f9cadcbcc0e118200");
        assert_eq!(prepare_password(Mech::Sha256, "u", "I\u{00AD}X").unwrap(), "IX");
        assert_eq!(sasl_name("a=b,c"), "a=3Db=2Cc");
    }
}
