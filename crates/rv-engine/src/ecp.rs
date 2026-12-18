//! Parse ECP XML answers for `query/apps` and `query/active-app`.

use roxmltree::{Document, Node};

use crate::views::AppView;
use crate::{Error, ErrorKind, Result};

/// Parse the `app` child elements of a `query/apps` XML answer.
pub(crate) fn parse_apps(xml: &str) -> Result<Vec<AppView>> {
    let doc = parse_xml(xml)?;
    let apps = doc
        .root_element()
        .children()
        .filter(|node| node.is_element() && node.tag_name().name() == "app")
        .map(app_from_node)
        .collect();
    Ok(apps)
}

/// Parse the `app` and optional `screensaver` children of a `query/active-app` XML answer.
pub(crate) fn parse_active_app(xml: &str) -> Result<(Option<AppView>, Option<AppView>)> {
    let doc = parse_xml(xml)?;
    let mut app = None;
    let mut screensaver = None;
    for node in doc.root_element().children() {
        if !node.is_element() {
            continue;
        }
        match node.tag_name().name() {
            "app" if app.is_none() => app = Some(app_from_node(node)),
            "screensaver" if screensaver.is_none() => screensaver = Some(app_from_node(node)),
            _ => {}
        }
    }
    Ok((app, screensaver))
}

fn parse_xml(xml: &str) -> Result<Document<'_>> {
    Document::parse(xml).map_err(|err| {
        Error::new(
            ErrorKind::Failed,
            format!("the ECP XML answer is not valid: {err}"),
        )
        .with_source(err)
    })
}

fn app_from_node(node: Node<'_, '_>) -> AppView {
    AppView {
        id: node.attribute("id").map(str::to_owned),
        name: node
            .text()
            .map_or_else(String::new, |text| text.trim().to_owned()),
        kind: node.attribute("type").map(str::to_owned),
        version: node.attribute("version").map(str::to_owned),
    }
}

#[cfg(test)]
mod tests {
    use super::{parse_active_app, parse_apps};
    use crate::ErrorKind;
    use crate::views::AppView;

    #[test]
    fn parse_apps_reads_three_apps_and_bare_app() {
        let xml = concat!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\" ?>",
            "<apps>",
            "<app id=\"dev\" type=\"appl\" version=\"1.0.0\">  Test App  </app>",
            "<app id=\"11\" type=\"appl\" version=\"2.0.1\">Channel Eleven</app>",
            "<app id=\"tvinput.hdmi1\" type=\"tvin\" version=\"1.0.0\">HDMI 1</app>",
            "<app>Bare App</app>",
            "</apps>"
        );
        let apps = parse_apps(xml).expect("parse apps");
        assert_eq!(
            apps,
            vec![
                AppView {
                    id: Some(String::from("dev")),
                    name: String::from("Test App"),
                    kind: Some(String::from("appl")),
                    version: Some(String::from("1.0.0")),
                },
                AppView {
                    id: Some(String::from("11")),
                    name: String::from("Channel Eleven"),
                    kind: Some(String::from("appl")),
                    version: Some(String::from("2.0.1")),
                },
                AppView {
                    id: Some(String::from("tvinput.hdmi1")),
                    name: String::from("HDMI 1"),
                    kind: Some(String::from("tvin")),
                    version: Some(String::from("1.0.0")),
                },
                AppView {
                    id: None,
                    name: String::from("Bare App"),
                    kind: None,
                    version: None,
                },
            ]
        );
    }

    #[test]
    fn parse_ignores_unknown_elements_and_attributes() {
        let apps_xml =
            "<apps extra=\"1\"><note>skip</note><app id=\"dev\" subtype=\"ndka\">Dev</app></apps>";
        let apps = parse_apps(apps_xml).expect("parse apps");
        assert_eq!(
            apps,
            vec![AppView {
                id: Some(String::from("dev")),
                name: String::from("Dev"),
                kind: None,
                version: None,
            }]
        );

        let active_xml = "<active-app extra=\"1\"><other>x</other><app id=\"11\" subtype=\"ndka\">Eleven</app></active-app>";
        let (app, screensaver) = parse_active_app(active_xml).expect("parse active app");
        assert_eq!(
            app,
            Some(AppView {
                id: Some(String::from("11")),
                name: String::from("Eleven"),
                kind: None,
                version: None,
            })
        );
        assert_eq!(screensaver, None);
    }

    #[test]
    fn parse_active_app_reads_home_screen_and_screensaver() {
        let (home, no_ss) =
            parse_active_app("<active-app><app>Roku</app></active-app>").expect("home");
        assert_eq!(
            home,
            Some(AppView {
                id: None,
                name: String::from("Roku"),
                kind: None,
                version: None,
            })
        );
        assert_eq!(no_ss, None);

        let xml = concat!(
            "<active-app>",
            "<app id=\"dev\" type=\"appl\" version=\"1.0.0\">Dev</app>",
            "<screensaver id=\"ss-1\" type=\"ss\" version=\"0.1.0\">Clock</screensaver>",
            "</active-app>"
        );
        let (app, screensaver) = parse_active_app(xml).expect("active with screensaver");
        assert_eq!(app.and_then(|item| item.id).as_deref(), Some("dev"));
        assert_eq!(
            screensaver,
            Some(AppView {
                id: Some(String::from("ss-1")),
                name: String::from("Clock"),
                kind: Some(String::from("ss")),
                version: Some(String::from("0.1.0")),
            })
        );
    }

    #[test]
    fn invalid_xml_returns_failed() {
        let bad = "<apps><app id=\"dev\">unclosed</apps>";
        assert_eq!(
            parse_apps(bad).expect_err("invalid apps xml").kind(),
            ErrorKind::Failed
        );
        assert_eq!(
            parse_active_app(bad)
                .expect_err("invalid active xml")
                .kind(),
            ErrorKind::Failed
        );
    }
}
