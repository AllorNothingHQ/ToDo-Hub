//! Where a calendar password may be sent.

use http::Uri;

const APPLE: &str = "https://caldav.icloud.com/";
const APPLE_DOMAIN: &str = "icloud.com";

/// Apple's hosts over `https`, unless a test build was told otherwise.
#[derive(Debug, Clone)]
pub struct Rules {
    pub(crate) base: String,
    /// Test builds only: the one server that may get the password instead of Apple.
    #[cfg(feature = "test-server")]
    test: Option<String>,
}

impl Default for Rules {
    fn default() -> Self {
        Self {
            base: APPLE.to_owned(),
            #[cfg(feature = "test-server")]
            test: None,
        }
    }
}

/// `scheme://authority`, lower case.
pub(crate) fn origin(uri: &Uri) -> Option<String> {
    Some(format!("{}://{}", uri.scheme_str()?, uri.authority()?).to_ascii_lowercase())
}

impl Rules {
    /// Talks to one test server instead of Apple.
    #[cfg(feature = "test-server")]
    pub fn test(url: &str) -> Self {
        let base = format!("{}/", url.trim_end_matches('/'));
        let test = base.parse::<Uri>().ok().and_then(|uri| origin(&uri));
        Self { base, test }
    }

    /// Apple. A test build takes another server from `TODOHUB_TEST_CALDAV_URL`.
    pub fn from_env() -> Self {
        #[cfg(feature = "test-server")]
        if let Ok(url) = std::env::var("TODOHUB_TEST_CALDAV_URL")
            && !url.trim().is_empty()
        {
            return Self::test(url.trim());
        }
        Self::default()
    }

    /// Whether this address may be asked, with the password.
    pub fn allows(&self, address: &str) -> bool {
        let Ok(uri) = address.parse::<Uri>() else {
            return false;
        };
        let Some(authority) = uri.authority() else {
            return false;
        };
        if authority.as_str().contains('@') {
            return false;
        }
        #[cfg(feature = "test-server")]
        if let Some(test) = &self.test {
            return origin(&uri).as_ref() == Some(test);
        }
        let host = authority.host().to_ascii_lowercase();
        let apple = host == APPLE_DOMAIN
            || host
                .strip_suffix(APPLE_DOMAIN)
                .is_some_and(|sub| sub.ends_with('.'));
        uri.scheme_str() == Some("https")
            && apple
            && matches!(authority.port_u16(), None | Some(443))
    }
}
