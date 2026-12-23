//! One module per namespace. A module declares its types, methods and topics.

use crate::method::Registry;

macro_rules! namespaces {
    ($($module:ident: $($register:ident)+;)+) => {
        $(pub mod $module;)+

        pub(crate) fn register(registry: &mut Registry) {
            $($($module::$register(registry);)+)+
        }
    };
}

namespaces! {
    system: register_methods register_topics;
    event: register_methods;
    job: register_methods register_topics;
    session: register_methods register_topics;
    turn: register_methods;
    approval: register_methods register_topics;
    orchestration: register_methods register_topics;
    run: register_methods register_topics;
    extension: register_methods register_topics;
    memory: register_methods;
    browser: register_methods register_topics;
    code: register_methods;
}
