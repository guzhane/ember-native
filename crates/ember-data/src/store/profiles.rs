//! Household profiles: name, avatar colour, optional 4-digit PIN (a household lock, not
//! security) and the autoplay setting. Watch history and My List rows carry the profile id.

use super::{now, Result, Store, StoreError};
use crate::model::{Profile, ProfileId, SubtitleLang};
use rusqlite::{params, OptionalExtension};
use sha2::{Digest, Sha256};

/// Avatar colours, indexed by [`Profile::color`].
pub const PROFILE_COLORS: [&str; 8] = [
    "#F5B83D", "#E5484D", "#3E9BF5", "#46A758", "#8E4EC6", "#F76B15", "#12A594", "#D6409F",
];

/// Longest profile name, in characters.
pub const PROFILE_NAME_MAX: usize = 24;

/// Why a profile call was refused. Returned inside [`StoreError::ToSqlConversionFailure`];
/// see [`ProfileError::of`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProfileError {
    /// No profile with that id.
    NotFound,
    /// Name empty or longer than [`PROFILE_NAME_MAX`] characters after trimming.
    InvalidName,
    /// A PIN must be exactly 4 ASCII digits.
    InvalidPin,
    /// Subtitle language must be `"en"` or `"tr"`.
    InvalidSubtitleLang,
    /// Profile 1 cannot be deleted.
    CannotDeleteDefault,
}

impl ProfileError {
    /// The `ProfileError` inside a store error, if that is what it is.
    pub fn of(e: &StoreError) -> Option<ProfileError> {
        match e {
            StoreError::ToSqlConversionFailure(b) => b.downcast_ref::<ProfileError>().copied(),
            _ => None,
        }
    }

    fn err(self) -> StoreError {
        StoreError::ToSqlConversionFailure(Box::new(self))
    }
}

impl std::fmt::Display for ProfileError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            ProfileError::NotFound => "profile not found",
            ProfileError::InvalidName => "profile name must be 1 to 24 characters",
            ProfileError::InvalidPin => "PIN must be exactly 4 digits",
            ProfileError::InvalidSubtitleLang => "subtitle language must be en or tr",
            ProfileError::CannotDeleteDefault => "the default profile cannot be deleted",
        })
    }
}

impl std::error::Error for ProfileError {}

/// `name` trimmed, when it is 1..=[`PROFILE_NAME_MAX`] characters.
pub fn normalize_profile_name(name: &str) -> Option<String> {
    let n = name.trim();
    let len = n.chars().count();
    (1..=PROFILE_NAME_MAX).contains(&len).then(|| n.to_string())
}

/// Exactly 4 ASCII digits.
pub fn valid_pin(pin: &str) -> bool {
    pin.len() == 4 && pin.bytes().all(|b| b.is_ascii_digit())
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) || !s.is_ascii() {
        return None;
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok())
        .collect()
}

fn pin_hash(salt: &[u8], pin: &str) -> String {
    let mut h = Sha256::new();
    h.update(salt);
    h.update(pin.as_bytes());
    hex(h.finalize().as_slice())
}

/// `"<salt hex>$<sha256(salt || pin) hex>"` with 16 random bytes of salt.
fn hash_pin(pin: &str) -> Result<String> {
    let mut salt = [0u8; 16];
    getrandom::fill(&mut salt).map_err(|e| {
        StoreError::ToSqlConversionFailure(format!("no randomness for the PIN salt: {e}").into())
    })?;
    Ok(format!("{}${}", hex(&salt), pin_hash(&salt, pin)))
}

fn pin_matches(stored: &str, pin: &str) -> bool {
    let Some((salt, hash)) = stored.split_once('$') else {
        return false;
    };
    unhex(salt).is_some_and(|salt| pin_hash(&salt, pin) == hash.to_ascii_lowercase())
}

const COLS: &str = "id, name, color, pin != '', autoplay, subtitle_lang";

fn profile_row(r: &rusqlite::Row) -> rusqlite::Result<Profile> {
    let lang_raw: String = r.get(5)?;
    Ok(Profile {
        id: ProfileId(r.get(0)?),
        name: r.get(1)?,
        color: (r.get::<_, i64>(2)?.rem_euclid(8)) as u8,
        has_pin: r.get(3)?,
        autoplay: r.get(4)?,
        subtitle_lang: SubtitleLang::parse(&lang_raw).unwrap_or_default(),
    })
}

impl Store {
    /// All profiles, in picker order.
    pub fn profiles(&self) -> Result<Vec<Profile>> {
        let mut st = self
            .conn
            .prepare_cached(&format!("SELECT {COLS} FROM profiles ORDER BY sort, id"))?;
        let rows = st.query_map([], profile_row)?;
        rows.collect()
    }

    pub fn profile(&self, id: ProfileId) -> Result<Option<Profile>> {
        self.conn
            .prepare_cached(&format!("SELECT {COLS} FROM profiles WHERE id=?"))?
            .query_row([id.0], profile_row)
            .optional()
    }

    fn require_profile(&self, id: ProfileId) -> Result<Profile> {
        self.profile(id)?
            .ok_or_else(|| ProfileError::NotFound.err())
    }

    /// A new profile, last in the picker. `name` is trimmed and must be 1..=24 characters
    /// ([`ProfileError::InvalidName`]); `color` is taken modulo 8.
    pub fn create_profile(&mut self, name: &str, color: u8) -> Result<Profile> {
        let name = normalize_profile_name(name).ok_or_else(|| ProfileError::InvalidName.err())?;
        self.conn.execute(
            "INSERT INTO profiles(name, color, created, sort)
             VALUES(?1, ?2, ?3, (SELECT COALESCE(MAX(sort), 0) + 1 FROM profiles))",
            params![name, color % 8, now()],
        )?;
        let id = ProfileId(self.conn.last_insert_rowid());
        self.require_profile(id)
    }

    pub fn rename_profile(&mut self, id: ProfileId, name: &str) -> Result<()> {
        let name = normalize_profile_name(name).ok_or_else(|| ProfileError::InvalidName.err())?;
        self.update_profile(id, "name", rusqlite::types::Value::Text(name))
    }

    /// `color` is taken modulo 8.
    pub fn set_profile_color(&mut self, id: ProfileId, color: u8) -> Result<()> {
        self.update_profile(id, "color", i64::from(color % 8).into())
    }

    pub fn set_profile_autoplay(&mut self, id: ProfileId, on: bool) -> Result<()> {
        self.update_profile(id, "autoplay", i64::from(on).into())
    }

    pub fn set_profile_subtitle_lang(&mut self, id: ProfileId, lang: SubtitleLang) -> Result<()> {
        self.update_profile(
            id,
            "subtitle_lang",
            rusqlite::types::Value::Text(lang.as_str().to_string()),
        )
    }

    /// `Some(pin)` sets the PIN (exactly 4 ASCII digits, else [`ProfileError::InvalidPin`]);
    /// `None` removes it. Checking the current PIN first is the caller's business.
    pub fn set_profile_pin(&mut self, id: ProfileId, pin: Option<&str>) -> Result<()> {
        let stored = match pin {
            Some(p) if valid_pin(p) => hash_pin(p)?,
            Some(_) => return Err(ProfileError::InvalidPin.err()),
            None => String::new(),
        };
        self.update_profile(id, "pin", rusqlite::types::Value::Text(stored))
    }

    /// True when `pin` unlocks the profile, or the profile has no PIN.
    pub fn check_profile_pin(&self, id: ProfileId, pin: &str) -> Result<bool> {
        let stored: String = self
            .conn
            .query_row("SELECT pin FROM profiles WHERE id=?", [id.0], |r| r.get(0))
            .optional()?
            .ok_or_else(|| ProfileError::NotFound.err())?;
        Ok(stored.is_empty() || pin_matches(&stored, pin))
    }

    /// Deletes a profile with its watch history, My List, profile home rows, and impressions,
    /// in one transaction. Profile 1 cannot be deleted ([`ProfileError::CannotDeleteDefault`]).
    pub fn delete_profile(&mut self, id: ProfileId) -> Result<()> {
        if id == ProfileId::DEFAULT {
            return Err(ProfileError::CannotDeleteDefault.err());
        }
        let tx = self.conn.transaction()?;
        if tx.execute("DELETE FROM profiles WHERE id=?", [id.0])? == 0 {
            return Err(ProfileError::NotFound.err());
        }
        tx.execute("DELETE FROM watch_history WHERE profile=?", [id.0])?;
        tx.execute("DELETE FROM my_list WHERE profile=?", [id.0])?;
        tx.execute("DELETE FROM profile_home_rows WHERE profile=?", [id.0])?;
        tx.execute("DELETE FROM home_impressions WHERE profile=?", [id.0])?;
        tx.commit()
    }

    fn update_profile(
        &mut self,
        id: ProfileId,
        col: &'static str,
        v: rusqlite::types::Value,
    ) -> Result<()> {
        let n = self.conn.execute(
            &format!("UPDATE profiles SET {col}=?1 WHERE id=?2"),
            params![v, id.0],
        )?;
        if n == 0 {
            return Err(ProfileError::NotFound.err());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{ItemRef, Kind};

    #[test]
    fn default_profiles_seeded_han_and_nur() {
        let s = Store::open_in_memory().unwrap();
        let p = s.profiles().unwrap();
        assert_eq!(p.len(), 2);
        assert_eq!(
            p[0],
            Profile {
                id: ProfileId::DEFAULT,
                name: "Han".into(),
                color: 0,
                has_pin: false,
                autoplay: true,
                subtitle_lang: SubtitleLang::En,
            }
        );
        assert_eq!(
            p[1],
            Profile {
                id: ProfileId(2),
                name: "Nur".into(),
                color: 1,
                has_pin: false,
                autoplay: true,
                subtitle_lang: SubtitleLang::Tr,
            }
        );
    }

    #[test]
    fn create_rename_colour_autoplay_subtitle_lang() {
        let mut s = Store::open_in_memory().unwrap();
        let k = s.create_profile("  Kids  ", 10).unwrap();
        assert_eq!(
            (k.name.as_str(), k.color, k.subtitle_lang),
            ("Kids", 2, SubtitleLang::En)
        );
        assert_ne!(k.id, ProfileId::DEFAULT);
        let bad = s.create_profile("   ", 0).unwrap_err();
        assert_eq!(ProfileError::of(&bad), Some(ProfileError::InvalidName));
        let long = "x".repeat(25);
        assert_eq!(
            ProfileError::of(&s.create_profile(&long, 0).unwrap_err()),
            Some(ProfileError::InvalidName)
        );
        // 24 multi-byte characters are fine
        s.create_profile(&"é".repeat(24), 0).unwrap();
        s.rename_profile(k.id, "Children").unwrap();
        s.set_profile_color(k.id, 15).unwrap();
        s.set_profile_autoplay(k.id, false).unwrap();
        s.set_profile_subtitle_lang(k.id, SubtitleLang::Tr).unwrap();
        let k2 = s.profile(k.id).unwrap().unwrap();
        assert_eq!(
            (k2.name.as_str(), k2.color, k2.autoplay, k2.subtitle_lang),
            ("Children", 7, false, SubtitleLang::Tr)
        );
        let names: Vec<String> = s.profiles().unwrap().into_iter().map(|p| p.name).collect();
        assert_eq!(
            names[..3],
            ["Han".to_string(), "Nur".to_string(), "Children".to_string()]
        );
        assert_eq!(
            ProfileError::of(&s.rename_profile(ProfileId(99), "x").unwrap_err()),
            Some(ProfileError::NotFound)
        );
        assert_eq!(
            ProfileError::of(
                &s.set_profile_subtitle_lang(ProfileId(99), SubtitleLang::Tr)
                    .unwrap_err()
            ),
            Some(ProfileError::NotFound)
        );
        assert!(s.profile(ProfileId(99)).unwrap().is_none());
    }

    #[test]
    fn pin_set_check_clear() {
        let mut s = Store::open_in_memory().unwrap();
        let id = ProfileId::DEFAULT;
        assert!(s.check_profile_pin(id, "").unwrap(), "no PIN: always open");
        s.set_profile_pin(id, Some("0420")).unwrap();
        assert!(s.profile(id).unwrap().unwrap().has_pin);
        assert!(s.check_profile_pin(id, "0420").unwrap());
        assert!(!s.check_profile_pin(id, "0421").unwrap());
        assert!(!s.check_profile_pin(id, "").unwrap());
        let stored: String = s
            .conn
            .query_row("SELECT pin FROM profiles WHERE id=1", [], |r| r.get(0))
            .unwrap();
        let (salt, hash) = stored.split_once('$').unwrap();
        assert_eq!((salt.len(), hash.len()), (32, 64));
        assert!(!stored.contains("0420"));
        // a second set uses a fresh salt
        s.set_profile_pin(id, Some("0420")).unwrap();
        let again: String = s
            .conn
            .query_row("SELECT pin FROM profiles WHERE id=1", [], |r| r.get(0))
            .unwrap();
        assert_ne!(stored, again);
        for bad in ["123", "12345", "12a4", "١٢٣٤", " 123"] {
            assert_eq!(
                ProfileError::of(&s.set_profile_pin(id, Some(bad)).unwrap_err()),
                Some(ProfileError::InvalidPin),
                "{bad:?}"
            );
        }
        assert!(
            s.check_profile_pin(id, "0420").unwrap(),
            "bad input kept the PIN"
        );
        s.set_profile_pin(id, None).unwrap();
        assert!(!s.profile(id).unwrap().unwrap().has_pin);
        assert!(s.check_profile_pin(id, "9999").unwrap());
        assert_eq!(
            ProfileError::of(&s.check_profile_pin(ProfileId(42), "1").unwrap_err()),
            Some(ProfileError::NotFound)
        );
    }

    #[test]
    fn delete_cascades_and_default_is_kept() {
        let mut s = Store::open_in_memory().unwrap();
        let k = s.create_profile("Kids", 1).unwrap();
        let m = ItemRef::trex(Kind::Movie, "7");
        for p in [ProfileId::DEFAULT, k.id] {
            s.conn
                .execute(
                    "INSERT INTO watch_history(profile, source, kind, id, pos, total, updated) VALUES(?,'trex','movie','7',600,6000,1)",
                    [p.0],
                )
                .unwrap();
            s.toggle_my_list(p, &m).unwrap();
        }
        let e = s.delete_profile(ProfileId::DEFAULT).unwrap_err();
        assert_eq!(
            ProfileError::of(&e),
            Some(ProfileError::CannotDeleteDefault)
        );
        s.delete_profile(k.id).unwrap();
        assert!(s.profile(k.id).unwrap().is_none());
        let count = |t: &str, p: i64| -> i64 {
            s.conn
                .query_row(
                    &format!("SELECT COUNT(*) FROM {t} WHERE profile=?"),
                    [p],
                    |r| r.get(0),
                )
                .unwrap()
        };
        assert_eq!(
            (count("watch_history", k.id.0), count("my_list", k.id.0)),
            (0, 0)
        );
        assert_eq!((count("watch_history", 1), count("my_list", 1)), (1, 1));
        assert_eq!(
            ProfileError::of(&s.delete_profile(k.id).unwrap_err()),
            Some(ProfileError::NotFound)
        );
    }
}
