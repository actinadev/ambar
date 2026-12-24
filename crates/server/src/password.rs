//! Password rules and hashing (DESIGN §12). Everything here is slow on purpose and runs outside
//! database transactions; over the network only through `api::argon`, at most four at once.

use ambar_core::model::Secret;
use ambar_core::{AmbarError, Code, Result, paths};
use argon2::password_hash::{PasswordHasher, PasswordVerifier, phc::PasswordHash};
use argon2::{Algorithm, Argon2, Params, Version};
use unicode_normalization::UnicodeNormalization;

/// Characters.
const MIN: usize = 8;
/// Bytes.
const MAX: usize = 256;

/// Argon2id: 64 MiB, two passes, one lane.
fn argon() -> Argon2<'static> {
    Argon2::new(Algorithm::Argon2id, Version::V0x13, Params::new(64 * 1024, 2, 1, None).expect("valid parameters"))
}

/// A hash with the parameters of [`argon`] that no password is known for: what a sign-in is checked
/// against when there is no account to check, so that it costs the same.
pub const DUMMY: &str = "$argon2id$v=19$m=65536,t=2,p=1$YW1iYXItbm8tYWNjb3VudA$S8Dq2yT0m5cVwQh1rZ7uXnKp3LfE9aGbJ4oYi6RtMsU";

/// Passwords that guessing starts with, of those long enough to pass the length rule.
const COMMON: &str = "\
12345678 123456789 1234567890 12345678910 0123456789 987654321 9876543210 87654321 11111111 00000000 88888888 99999999 \
12341234 11223344 1122334455 123123123 123321123 147258369 123654789 789456123 741852963 159753456 11112222 12344321 \
password password1 password12 password123 password1234 password! passw0rd p@ssword p@ssw0rd pa55word mypassword \
qwertyui qwertyuiop qwerty12 qwerty123 qwerty1234 qwerty12345 1qaz2wsx 1q2w3e4r 1q2w3e4r5t q1w2e3r4 q1w2e3r4t5 zaq12wsx \
qazwsxedc asdfghjk asdfghjkl asdf1234 asdfasdf zxcvbnm1 zxcvbnm123 abcd1234 abc12345 a1b2c3d4 aa123456 a1234567 a12345678 \
iloveyou iloveyou1 sunshine princess football baseball basketball superman batman123 starwars pokemon1 minecraft fortnite \
trustno1 whatever computer internet samsung1 letmein1 welcome1 welcome123 admin123 admin1234 administrator changeme \
changeme123 default1 test1234 testtest guest123 master123 dragon123 monkey123 shadow123 michael1 jennifer jordan23 charlie1 \
unrealengine unreal123 unity123 godot123 gamedev1 gamedev123 ambar123 ambar1234 ambarambar \
sifre123 sifre1234 parola123 parola1234 sifresifre galatasaray galatasaray1905 fenerbahce fenerbahce1907 besiktas \
besiktas1903 trabzonspor istanbul istanbul34 turkiye1 turkiye123 seniseviyorum";

/// Different keyboards spell the same letter with different code points.
fn normalized(p: &Secret) -> String {
    p.0.nfc().collect()
}

/// Whether `p` may become the password of `user`. Messages never repeat any of it.
pub fn check(user: &str, p: &Secret) -> Result<()> {
    let bad =
        |why: &str| Err(AmbarError::invalid(why).hint("Three or four random words make a good one; a password manager remembers it."));
    if p.0.is_empty() {
        return Err(AmbarError::new(Code::PasswordRequired, "Choose a password for this account.").hint("Use at least 8 characters."));
    }
    let n = normalized(p);
    if n.chars().count() < MIN {
        return bad("This password is too short: use at least 8 characters.");
    }
    if n.len() > MAX {
        return bad("This password is too long: use at most 256 bytes.");
    }
    if paths::key(n.trim()) == paths::key(user.trim()) {
        return bad("The password cannot be the user name.");
    }
    let lower = n.trim().to_lowercase();
    if COMMON.split(' ').any(|c| c == lower) {
        return bad("This is one of the most common passwords, the first ones anybody tries.");
    }
    Ok(())
}

/// The PHC string to store. `check` comes first.
pub fn hash(p: &Secret) -> Result<String> {
    let h: PasswordHash = argon().hash_password(normalized(p).as_bytes()).map_err(failed)?;
    Ok(h.to_string())
}

/// Checks `p` against a stored hash; without one, does the same work and says no.
pub fn verify(p: &Secret, stored: Option<&str>) -> Result<bool> {
    let parsed = stored.and_then(|s| {
        // A damaged value in the database is an account nobody can sign in to, not a server error.
        PasswordHash::new(s).inspect_err(|e| tracing::error!("a stored password hash is unreadable: {e}")).ok()
    });
    let real = parsed.is_some();
    let against = parsed.unwrap_or_else(|| PasswordHash::new(DUMMY).expect("the dummy hash parses"));
    match argon().verify_password(normalized(p).as_bytes(), &against) {
        Ok(()) => Ok(real),
        Err(argon2::password_hash::Error::PasswordInvalid) => Ok(false),
        Err(e) => Err(failed(e)),
    }
}

/// In practice: out of memory.
fn failed(e: argon2::password_hash::Error) -> AmbarError {
    AmbarError::internal(format!("password hashing failed: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(p: &str) -> Secret {
        Secret(p.into())
    }

    #[test]
    fn rules() {
        for (user, p) in [
            ("ali", "short77"),
            ("ali", "şğıöüçİ"),
            ("ali", "Password123"),
            ("ali", "GALATASARAY"),
            ("ali", " 12345678 "),
            ("Ali Veli Can", "ali veli can"),
            ("ali", &"x".repeat(257)),
        ] {
            let e = check(user, &s(p)).unwrap_err();
            assert_eq!(e.code, Code::Invalid, "{p}");
            let said = format!("{} {}", e.message, e.hint.unwrap_or_default());
            assert!(!said.contains(p.trim()), "{said}");
        }
        assert_eq!(check("ali", &s("")).unwrap_err().code, Code::PasswordRequired);
        check("ali", &s("şğıöüçİı")).unwrap();
        check("ali", &s(&"x".repeat(256))).unwrap();
        check("ali", &s("mavi kedi 7 dağ")).unwrap();
    }

    #[test]
    fn hashes_verify_across_unicode_forms() {
        let stored = hash(&s("güneş ışığı")).unwrap();
        assert!(stored.starts_with("$argon2id$v=19$m=65536,t=2,p=1$"), "{stored}");
        let decomposed: String = "güneş ışığı".nfd().collect();
        assert_ne!(decomposed, "güneş ışığı");
        assert!(verify(&s(&decomposed), Some(&stored)).unwrap());
        assert!(!verify(&s("gunes isigi"), Some(&stored)).unwrap());
        assert_ne!(stored, hash(&s("güneş ışığı")).unwrap(), "salted");
    }

    /// An unknown name costs what a wrong password costs: same algorithm, parameters, salt and output size.
    #[test]
    fn the_dummy_is_the_same_work_and_never_matches() {
        let real = hash(&s("some password")).unwrap();
        let (a, b) = (PasswordHash::new(&real).unwrap(), PasswordHash::new(DUMMY).unwrap());
        assert_eq!((a.algorithm, a.version, a.params.to_string()), (b.algorithm, b.version, b.params.to_string()));
        assert_eq!(a.hash.unwrap().len(), b.hash.unwrap().len());
        assert_eq!(a.salt.unwrap().len(), b.salt.unwrap().len());
        assert!(!verify(&s("anything"), None).unwrap());
        assert!(!verify(&s("anything"), Some("damaged")).unwrap());
    }
}
