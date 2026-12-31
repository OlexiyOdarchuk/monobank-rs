//! One event, one run of the handler, on axum and actix-web (`once` has the tests).

#![cfg(all(feature = "axum", feature = "actix-web"))]

#[path = "support/webhook_subject.rs"]
mod subject;

use subject::{Personal, once};

once::on_each_framework!(Personal<false>);

/// The same receiver: what differs, and what must not.
mod corporate {
    use super::{Personal, once};

    once::on_each_framework!(Personal<true>:
        a_forged_delivery_leaves_no_trace,
        an_odd_body_is_no_payment,
        keys_begin_with_the_name_of_the_api,
        only_the_personal_webhook_answers_get,
        two_content_types_are_accepted,
        a_store_that_fails_after_the_handler_is_noticed,
    );
}
