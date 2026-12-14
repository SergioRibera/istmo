//! Installers from `register_default_hosts` run on every runtime built
//! after them, before the app's own registrations.

use std::sync::Arc;

use istmo_core::Runtime;

fn declare_demo(runtime: &Arc<Runtime>) {
    runtime.declare_plugin("demo.default_host");
}

#[test]
fn installers_run_on_new_runtimes() {
    assert!(
        !Runtime::mock()
            .runtime
            .is_plugin_declared("demo.default_host")
    );
    istmo_core::__private::register_default_hosts(declare_demo);
    assert!(
        Runtime::mock()
            .runtime
            .is_plugin_declared("demo.default_host")
    );
}
