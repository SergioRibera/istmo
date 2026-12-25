//! `org.freedesktop.portal.OpenURI`: opens a URL and hands the activation
//! token on to the app that shows it.

use std::collections::HashMap;
use std::time::Duration;

use futures_lite::{FutureExt as _, StreamExt as _};
use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};

const PORTAL: &str = "org.freedesktop.portal.Desktop";
const PORTAL_PATH: &str = "/org/freedesktop/portal/desktop";

/// How long the portal's verdict is awaited. Past it the person is taken
/// to be choosing an app in the portal's dialog.
const RESPONSE_WAIT: Duration = Duration::from_secs(5);

/// `Response` codes: 0 done, 1 cancelled by the person, 2 anything else.
const RESPONSE_FAILED: u32 = 2;

#[derive(Debug)]
pub(super) enum PortalError {
    Bus(zbus::Error),
    Failed,
}

impl std::fmt::Display for PortalError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Bus(error) => write!(f, "{error}"),
            Self::Failed => f.write_str("the portal could not open it"),
        }
    }
}

impl<E: Into<zbus::Error>> From<E> for PortalError {
    fn from(error: E) -> Self {
        Self::Bus(error.into())
    }
}

pub(super) async fn open(url: &str, token: &str) -> Result<(), PortalError> {
    let bus = zbus::Connection::session().await?;
    // Listening before asking: the answer may come before the call returns.
    let rule = zbus::MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .interface("org.freedesktop.portal.Request")?
        .member("Response")?
        .build();
    let mut responses = zbus::MessageStream::for_match_rule(rule, &bus, None).await?;
    let options = HashMap::from([("activation_token", Value::from(token))]);
    let request: OwnedObjectPath = bus
        .call_method(
            Some(PORTAL),
            PORTAL_PATH,
            Some("org.freedesktop.portal.OpenURI"),
            "OpenURI",
            &("", url, options),
        )
        .await?
        .body()
        .deserialize()?;

    let answered = async {
        while let Some(message) = responses.next().await {
            let message = message?;
            if message
                .header()
                .path()
                .map(zbus::zvariant::ObjectPath::as_str)
                != Some(request.as_str())
            {
                continue;
            }
            let (code, _): (u32, HashMap<String, OwnedValue>) = message.body().deserialize()?;
            return if code >= RESPONSE_FAILED {
                Err(PortalError::Failed)
            } else {
                Ok(())
            };
        }
        Ok(())
    };
    let waited = async {
        async_io::Timer::after(RESPONSE_WAIT).await;
        Ok(())
    };
    answered.or(waited).await
}
