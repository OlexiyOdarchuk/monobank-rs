//! What a report of undocumented behaviour says of the answer to a webhook.
//!
//! Its own test binary: a report is given once in a process, and after a body in which no
//! field is to blame the next such one is looked at a minute later.

#![cfg(all(feature = "axum", feature = "actix-web"))]

#[path = "support/webhook_subject.rs"]
mod subject;

use subject::{Installment, once};

once::on_each_framework!(Installment: a_report_names_the_answer_the_bank_got);
