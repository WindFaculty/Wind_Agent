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
    overview: register_methods register_topics;
    notification: register_methods register_topics;
    company: register_methods;
    assistant: register_methods register_topics;
    vm: register;
    orchestration: register_methods register_topics;
    workspace: register_methods register_topics;
    model: register_methods register_topics;
    setting: register_methods register_topics;
    file: register_methods;
    change: register_methods;
    git: register_methods;
    usage: register_methods;
    run: register_methods register_topics;
    extension: register_methods register_topics;
    memory: register_methods;
    browser: register_methods register_topics;
    code: register_methods;
}
