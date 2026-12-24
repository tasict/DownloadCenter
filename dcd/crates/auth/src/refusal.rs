use std::fmt;

/// Why a caller is not let in. Code, status and message are part of the API.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Refusal {
    NotSignedIn,
    /// QTS does not let the account use Download Center.
    NotOnList,
    TokenInvalid,
    TokenExpired,
    AddressNotAllowed,
    RateLimited,
    /// QTS said neither yes nor no. The page keeps its session then.
    Unavailable,
}

impl Refusal {
    pub fn code(self) -> &'static str {
        match self {
            Refusal::NotSignedIn => "not_signed_in",
            Refusal::NotOnList => "not_on_list",
            Refusal::TokenInvalid => "token_invalid",
            Refusal::TokenExpired => "token_expired",
            Refusal::AddressNotAllowed => "ip_not_allowed",
            Refusal::RateLimited => "rate_limited",
            Refusal::Unavailable => "auth_unavailable",
        }
    }

    pub fn status(self) -> u16 {
        match self {
            Refusal::NotSignedIn | Refusal::TokenInvalid | Refusal::TokenExpired => 401,
            Refusal::NotOnList | Refusal::AddressNotAllowed => 403,
            Refusal::RateLimited => 429,
            Refusal::Unavailable => 503,
        }
    }

    /// For the user, to be translated.
    pub fn message(self) -> &'static str {
        match self {
            Refusal::NotSignedIn => "Sign in first.",
            Refusal::NotOnList => {
                "This account does not have access to Download Center yet. Contact your administrator."
            }
            Refusal::TokenInvalid => "Invalid token",
            Refusal::TokenExpired => "The token has expired",
            Refusal::AddressNotAllowed => "The token is not allowed from this address",
            Refusal::RateLimited => "Too many requests",
            Refusal::Unavailable => "Cannot confirm the sign-in status with QTS. Try again later.",
        }
    }
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}

impl std::error::Error for Refusal {}

/// A request that is refused.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Denied {
    pub refusal: Refusal,
    /// The address, when this is worth the event `security.token_rejected`
    /// with the refusal's code as its reason.
    pub report: Option<String>,
}

impl From<Refusal> for Denied {
    fn from(refusal: Refusal) -> Denied {
        Denied {
            refusal,
            report: None,
        }
    }
}
