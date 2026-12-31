//! One callback, one run of the handler, on axum and actix-web (`once` has the tests).

#![cfg(all(feature = "axum", feature = "actix-web"))]

#[path = "support/webhook_subject.rs"]
mod subject;

use subject::{Installment, once};

once::on_each_framework!(Installment);
