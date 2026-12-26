//! One-time pairing codes, and the browser sessions they open.

use std::collections::HashSet;
use std::sync::{Mutex, PoisonError};

const COOKIE: &str = "__Host-session";
/// 32 symbols without look-alikes (0/O, 1/I), so 8 of them hold 40 random bits. That is too many
/// to guess over the network, so wrong codes need no lockout.
const SYMBOLS: &[u8; 32] = b"23456789ABCDEFGHJKLMNPQRSTUVWXYZ";

pub struct Pairing(Mutex<State>);

struct State {
    code: String,
    sessions: HashSet<String>,
}

impl Pairing {
    pub fn new() -> Self {
        Self(Mutex::new(State {
            code: random_code(),
            sessions: HashSet::new(),
        }))
    }

    /// The current code, grouped for reading.
    pub fn code(&self) -> String {
        let state = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let (a, b) = state.code.split_at(4);
        format!("{a}-{b}")
    }

    /// Spends the code and returns a session cookie. Accepts any case and separators.
    pub fn redeem(&self, typed: &str) -> Option<String> {
        let typed: String = typed.chars().filter(char::is_ascii_alphanumeric).collect();
        let mut state = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if !typed.eq_ignore_ascii_case(&state.code) {
            return None;
        }
        state.code = random_code();
        let session = format!("{:032x}", u128::from_be_bytes(random()));
        state.sessions.insert(session.clone());
        Some(format!(
            "{COOKIE}={session}; Path=/; Secure; HttpOnly; SameSite=Strict"
        ))
    }

    /// Checks a request's `Cookie` header.
    pub fn is_paired(&self, cookies: &str) -> bool {
        let state = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        cookies.split(';').any(|cookie| {
            cookie
                .trim()
                .strip_prefix(COOKIE)
                .and_then(|c| c.strip_prefix('='))
                .is_some_and(|session| state.sessions.contains(session))
        })
    }
}

fn random_code() -> String {
    random::<8>()
        .map(|byte| char::from(SYMBOLS[usize::from(byte % 32)]))
        .iter()
        .collect()
}

fn random<const N: usize>() -> [u8; N] {
    let mut bytes = [0; N];
    getrandom::fill(&mut bytes).expect("the system random source works");
    bytes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn code_works_once_and_opens_a_session() {
        let pairing = Pairing::new();
        let code = pairing.code();
        assert_eq!(pairing.redeem(""), None);
        assert_eq!(pairing.redeem("AAAA-AAA"), None);
        let cookie = pairing.redeem(&code.to_lowercase()).unwrap();
        assert_eq!(pairing.redeem(&code), None);
        assert_ne!(pairing.code(), code);

        let session = cookie.split(';').next().unwrap();
        assert!(pairing.is_paired(&format!("other=1; {session}")));
        for bad in [
            "",
            COOKIE,
            &format!("{COOKIE}="),
            &format!("x{session}"),
            &format!("{session}0"),
        ] {
            assert!(!pairing.is_paired(bad), "{bad}");
        }
    }
}
