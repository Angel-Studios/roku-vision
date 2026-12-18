//! Developer app install and delete (sideload) over HTTP digest authentication.

use bytes::Bytes;
use reqwest::header::{self, HeaderValue};
use reqwest::multipart::{Form, Part};
use url::{Position, Url};

use crate::digest::{self, DigestInput};
use crate::error::{Api, error_from_status};
use crate::transport::{Transport, bearer_header, redirect_error};
use crate::{Error, ErrorKind, Result, Secret};

const DEFAULT_PRIMARY_ROUTE: &str = "/api/v0/ports/80/http/plugin_install";
const DEFAULT_FALLBACK_ROUTE: &str = "/sideload/plugin_install";
const DEVELOPER_USER: &str = "rokudev";
const MESSAGE_MARKER: &str = "Shell.create('Roku.Message')";

/// Configured URL paths for the developer installer (risk R6).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SideloadRoutes {
    /// First route to probe.
    pub primary: String,
    /// Optional fallback route when `primary` returns `404`.
    pub fallback: Option<String>,
}

impl Default for SideloadRoutes {
    fn default() -> Self {
        Self {
            primary: DEFAULT_PRIMARY_ROUTE.to_owned(),
            fallback: Some(DEFAULT_FALLBACK_ROUTE.to_owned()),
        }
    }
}

/// Final outcome of a sideload operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SideloadOutcome {
    /// The device installed the new developer app.
    Installed,
    /// The uploaded archive matched the already installed app.
    Identical,
    /// The device deleted the developer app.
    Deleted,
}

/// One `Roku.Message` item parsed from an installer HTML reply.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallerMessage {
    /// Message type, for example `success`, `info`, or `error`.
    pub kind: String,
    /// Message text shown by the installer.
    pub text: String,
}

/// Report returned by a successful sideload install or delete.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SideloadReport {
    /// Outcome of the operation.
    pub outcome: SideloadOutcome,
    /// Route that served the operation.
    pub route: String,
    /// Parsed installer messages from the HTML reply.
    pub messages: Vec<InstallerMessage>,
}

pub(crate) enum SideloadAction {
    Install(Bytes),
    Delete,
}

pub(crate) async fn run_sideload(
    transport: &Transport,
    base: &Url,
    routes: &SideloadRoutes,
    action: SideloadAction,
    dev_password: &Secret,
) -> Result<SideloadReport> {
    let mut candidates: Vec<&str> = vec![routes.primary.as_str()];
    if let Some(fallback) = &routes.fallback {
        candidates.push(fallback.as_str());
    }

    let x_auth = bearer_header(transport.token())?;
    let base_str = base.as_str().trim_end_matches('/');

    for (index, route) in candidates.iter().enumerate() {
        let is_last = index + 1 == candidates.len();
        let url = Url::parse(&format!("{base_str}{route}")).map_err(|err| {
            Error::new(ErrorKind::Protocol, format!("Invalid sideload URL: {err}")).with_source(err)
        })?;
        if !transport.endpoints().is_permitted(&url) {
            return Err(Error::new(
                ErrorKind::UntrustedHost,
                "The sideload URL does not match a permitted endpoint origin.",
            ));
        }

        let probe_req = transport
            .client()
            .post(url.clone())
            .timeout(transport.timeout())
            .header("x-authorization", x_auth.clone())
            .build()
            .map_err(|err| {
                Error::new(
                    ErrorKind::Protocol,
                    "Failed to build the sideload probe request.",
                )
                .with_source(err)
            })?;

        let probe_resp = transport
            .client()
            .execute(probe_req)
            .await
            .map_err(map_transport_error)?;

        let probe_status = probe_resp.status();
        if probe_status.is_redirection() {
            return Err(redirect_error(&url, &probe_resp));
        }

        let digest_header = if probe_status.as_u16() == 404 {
            if !is_last {
                continue;
            }
            if !probe_resp
                .headers()
                .contains_key("x-envoy-upstream-service-time")
            {
                return Err(
                    Error::new(ErrorKind::Unavailable, "the instance is not available")
                        .with_status(404),
                );
            }
            let tried = candidates.join(", ");
            return Err(Error::new(
                ErrorKind::NotFound,
                format!("The developer installer route was not found (tried: {tried})."),
            )
            .with_status(404));
        } else if probe_status.as_u16() == 401 {
            let challenges: Vec<&str> = probe_resp
                .headers()
                .get_all(header::WWW_AUTHENTICATE)
                .iter()
                .filter_map(|v| v.to_str().ok())
                .collect();
            let Some(challenge) = digest::find_challenge(challenges) else {
                return Err(
                    Error::new(ErrorKind::Auth, "The gateway refused the API token.")
                        .with_status(401),
                );
            };
            let uri = &url[Position::BeforePath..Position::AfterQuery];
            let cnonce = digest::new_cnonce();
            let header_text = digest::authorization(
                &challenge,
                &DigestInput {
                    username: DEVELOPER_USER,
                    password: dev_password.expose(),
                    method: "POST",
                    uri,
                    nc: 1,
                    cnonce: &cnonce,
                },
            )?;
            let mut val = HeaderValue::from_str(&header_text).map_err(|_| {
                Error::new(
                    ErrorKind::Protocol,
                    "The digest header contains an invalid character.",
                )
            })?;
            val.set_sensitive(true);
            Some(val)
        } else if probe_status.is_success() {
            None
        } else {
            let code = probe_status.as_u16();
            let has_upstream = probe_resp
                .headers()
                .contains_key("x-envoy-upstream-service-time");
            let body = probe_resp.bytes().await.unwrap_or_default();
            return Err(error_from_status(
                Api::Instance,
                code,
                !has_upstream && code == 404,
                &body,
            ));
        };

        let form = build_form(&action)?;
        let mut upload_builder = transport
            .client()
            .post(url.clone())
            .timeout(transport.upload_timeout())
            .header("x-authorization", x_auth.clone())
            .multipart(form);
        if let Some(auth) = digest_header {
            upload_builder = upload_builder.header(header::AUTHORIZATION, auth);
        }

        let upload_req = upload_builder.build().map_err(|err| {
            Error::new(
                ErrorKind::Protocol,
                "Failed to build the sideload upload request.",
            )
            .with_source(err)
        })?;

        let upload_resp = transport
            .client()
            .execute(upload_req)
            .await
            .map_err(map_transport_error)?;

        let upload_status = upload_resp.status();
        if upload_status.is_redirection() {
            return Err(redirect_error(&url, &upload_resp));
        }
        if upload_status.as_u16() == 401 {
            return Err(Error::new(
                ErrorKind::DeviceRefused,
                "the device refused the developer password",
            )
            .with_status(401));
        }
        if !upload_status.is_success() {
            let code = upload_status.as_u16();
            let has_upstream = upload_resp
                .headers()
                .contains_key("x-envoy-upstream-service-time");
            let body = upload_resp.bytes().await.unwrap_or_default();
            return Err(error_from_status(
                Api::Instance,
                code,
                !has_upstream && code == 404,
                &body,
            ));
        }

        let html = upload_resp.text().await.map_err(map_transport_error)?;
        let is_install = matches!(action, SideloadAction::Install(_));
        let (outcome, messages) = parse_installer_reply(&html, is_install)?;
        return Ok(SideloadReport {
            outcome,
            route: (*route).to_owned(),
            messages,
        });
    }

    Err(Error::new(
        ErrorKind::NotFound,
        "No developer installer route is configured.",
    ))
}

fn build_form(action: &SideloadAction) -> Result<Form> {
    match action {
        SideloadAction::Install(zip) => {
            let part = Part::bytes(zip.to_vec())
                .file_name("app.zip")
                .mime_str("application/zip")
                .map_err(|err| {
                    Error::new(ErrorKind::Protocol, "Invalid MIME type for upload.")
                        .with_source(err)
                })?;
            Ok(Form::new()
                .text("mysubmit", "Install")
                .part("archive", part))
        }
        SideloadAction::Delete => Ok(Form::new().text("mysubmit", "Delete").text("archive", "")),
    }
}

fn map_transport_error(err: reqwest::Error) -> Error {
    if err.is_timeout() {
        Error::new(ErrorKind::Unavailable, "The sideload request timed out.")
            .with_timeout()
            .with_source(err)
    } else {
        Error::new(ErrorKind::Unavailable, "The sideload request failed.").with_source(err)
    }
}

fn parse_installer_reply(
    html: &str,
    is_install: bool,
) -> Result<(SideloadOutcome, Vec<InstallerMessage>)> {
    let messages = parse_installer_messages(html);
    let has_error = messages
        .iter()
        .any(|m| m.kind.eq_ignore_ascii_case("error"))
        || html.contains("Install Failure");
    if has_error {
        let joined: String = if messages.is_empty() {
            "Install Failure".to_owned()
        } else {
            messages
                .iter()
                .map(|m| m.text.as_str())
                .collect::<Vec<_>>()
                .join("; ")
        };
        return Err(Error::new(ErrorKind::Failed, joined));
    }

    let has_success = messages
        .iter()
        .any(|m| m.kind.eq_ignore_ascii_case("success"));

    let outcome = if is_install {
        if html.contains("Identical to previous version")
            || messages
                .iter()
                .any(|m| m.text.contains("Identical to previous version"))
        {
            SideloadOutcome::Identical
        } else if has_success || html.contains("Install Success") {
            SideloadOutcome::Installed
        } else {
            return Err(Error::new(ErrorKind::Protocol, "unknown installer reply"));
        }
    } else if has_success || html.contains("Delete Succeeded") {
        SideloadOutcome::Deleted
    } else {
        return Err(Error::new(ErrorKind::Protocol, "unknown installer reply"));
    };

    Ok((outcome, messages))
}

fn parse_installer_messages(html: &str) -> Vec<InstallerMessage> {
    let mut out = Vec::new();
    let mut cursor = html;
    while let Some(pos) = cursor.find(MESSAGE_MARKER) {
        let after_marker = &cursor[pos + MESSAGE_MARKER.len()..];
        cursor = after_marker;

        let Some((kind, after_kind)) = parse_trigger(after_marker, "Set message type") else {
            continue;
        };
        let Some((text, after_text)) = parse_trigger(after_kind, "Set message content") else {
            continue;
        };
        out.push(InstallerMessage { kind, text });
        cursor = after_text;
    }
    out
}

fn parse_trigger<'a>(input: &'a str, event_name: &str) -> Option<(String, &'a str)> {
    let rest = input.trim_start().strip_prefix(".trigger(")?.trim_start();
    let (name, rest) = parse_single_quoted(rest)?;
    if name != event_name {
        return None;
    }
    let rest = rest.trim_start().strip_prefix(',')?.trim_start();
    let (value, rest) = parse_single_quoted(rest)?;
    let rest = rest.trim_start().strip_prefix(')')?;
    Some((value, rest))
}

fn parse_single_quoted(input: &str) -> Option<(String, &str)> {
    let rest = input.strip_prefix('\'')?;
    let mut out = String::new();
    let mut chars = rest.char_indices();
    while let Some((idx, ch)) = chars.next() {
        if ch == '\\' {
            let (_, escaped) = chars.next()?;
            out.push(escaped);
        } else if ch == '\'' {
            return Some((out, &rest[idx + 1..]));
        } else {
            out.push(ch);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::{InstallerMessage, SideloadOutcome, parse_installer_reply};
    use crate::ErrorKind;

    #[test]
    fn parses_success_info_and_error() {
        let ok_html = r#"<script>Shell.create('Roku.Message').trigger('Set message type', 'success').trigger('Set message content', 'Install Success.').trigger('Render', node);</script>"#;
        let (outcome, msgs) = parse_installer_reply(ok_html, true).unwrap();
        assert_eq!(outcome, SideloadOutcome::Installed);
        assert_eq!(
            msgs,
            vec![InstallerMessage {
                kind: "success".to_owned(),
                text: "Install Success.".to_owned(),
            }]
        );

        let same_html = r#"Shell.create('Roku.Message')
            .trigger('Set message type',   'info')
            .trigger('Set message content' , 'Identical to previous version -- not replacing.')"#;
        let (same, _) = parse_installer_reply(same_html, true).unwrap();
        assert_eq!(same, SideloadOutcome::Identical);

        let err_html = r#"Shell.create('Roku.Message').trigger('Set message type', 'error').trigger('Set message content', 'Install Failure: bad zip')"#;
        let err = parse_installer_reply(err_html, true).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::Failed);
        assert!(err.message().contains("bad zip"));

        let del_html = r#"Shell.create('Roku.Message').trigger('Set message type', 'success').trigger('Set message content', 'Delete Succeeded.')"#;
        let (deleted, _) = parse_installer_reply(del_html, false).unwrap();
        assert_eq!(deleted, SideloadOutcome::Deleted);

        let unknown = parse_installer_reply("<html>ok</html>", true).unwrap_err();
        assert_eq!(unknown.kind(), ErrorKind::Protocol);
    }
}
