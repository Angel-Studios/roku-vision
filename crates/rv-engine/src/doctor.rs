//! Local environment diagnostic checks.

use crate::views::{CheckStatus, CheckView, DecoderView, DoctorView};

/// Run the local diagnostic checks and return a [`DoctorView`].
#[must_use]
pub fn doctor() -> DoctorView {
    let report = rv_decode::probe_host();
    let check = if let Some(info) = report.info {
        let detail = match info.hardware {
            Some(true) => format!("{} (hardware)", info.name),
            Some(false) => format!("{} (software)", info.name),
            None => info.name.clone(),
        };
        CheckView {
            name: String::from("decoder"),
            status: CheckStatus::Ok,
            detail,
            fix: None,
            decoder: Some(DecoderView::from(&info)),
        }
    } else {
        let detail = report
            .error
            .map_or_else(|| String::from("No video decoder."), |err| err.to_string());
        CheckView {
            name: String::from("decoder"),
            status: CheckStatus::Fail,
            detail,
            fix: report.fix.map(str::to_owned),
            decoder: None,
        }
    };
    let ok = check.status != CheckStatus::Fail;
    DoctorView {
        ok,
        checks: vec![check],
    }
}
