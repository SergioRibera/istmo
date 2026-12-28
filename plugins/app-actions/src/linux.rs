//! App Actions on the session bus: this app as a provider, and its command
//! line as a client.

mod broker;
mod provider;
mod wire;

pub(crate) use broker::run_through_broker;
pub(crate) use provider::Provider;
