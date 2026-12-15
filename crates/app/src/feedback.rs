//! Feedback with no server to run: each button opens a form on GitHub in the
//! public Zazam repository, filled in with what Zazam already knows (the
//! game, Zazam's version, the engine). The user reads it and sends it
//! themselves; Zazam sends nothing.

/// Where Zazam's public releases, issues and discussions live.
pub const REPO: &str = "https://github.com/Tinkes-Productions/Zazam";

/// What a game's form is filled in with.
pub struct GameInfo {
    pub name: String,
    pub engine: String,
    pub steam_app_id: Option<u32>,
}

/// The page to open for one kind of feedback: `issue` (something broken),
/// `mod` (cheats for a game), `feedback` or `idea` (a feature request).
pub fn url(kind: &str, game: Option<&GameInfo>, version: &str) -> Result<String, String> {
    let name = game.map_or("", |g| g.name.as_str());
    let mut query: Vec<(&str, String)> = Vec::new();
    let path = match kind {
        "issue" => {
            query.push(("template", "bug_report.yml".into()));
            query.push((
                "title",
                if name.is_empty() {
                    "[Bug] ".into()
                } else {
                    format!("[Bug] {name}: ")
                },
            ));
            query.push(("version", version.into()));
            if let Some(g) = game {
                query.push(("game", g.name.clone()));
                query.push(("engine", g.engine.clone()));
            }
            "issues/new"
        }
        "mod" => {
            query.push(("template", "mod_suggestion.yml".into()));
            query.push(("title", format!("[Mod] {name}")));
            if let Some(g) = game {
                query.push(("game", g.name.clone()));
                if let Some(id) = g.steam_app_id {
                    query.push(("store", format!("https://store.steampowered.com/app/{id}")));
                }
            }
            "issues/new"
        }
        "feedback" => {
            query.push(("category", "general".into()));
            "discussions/new"
        }
        "idea" => {
            query.push(("category", "ideas".into()));
            "discussions/new"
        }
        _ => return Err("Zazam does not know that kind of feedback.".into()),
    };
    let query: Vec<String> = query
        .iter()
        .map(|(key, value)| format!("{key}={}", encode(value)))
        .collect();
    Ok(format!("{REPO}/{path}?{}", query.join("&")))
}

/// Percent-encodes a query value: letters, digits and `-._~` stay.
fn encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fills_in_a_bug_report() {
        let game = GameInfo {
            name: "R.E.P.O.".into(),
            engine: "unity-mono".into(),
            steam_app_id: Some(3241660),
        };
        let url = url("issue", Some(&game), "0.2.0").unwrap();
        assert!(url.starts_with(
            "https://github.com/Tinkes-Productions/Zazam/issues/new?template=bug_report.yml&"
        ));
        assert!(url.contains("&game=R.E.P.O.&engine=unity-mono"));
        assert!(url.contains("title=%5BBug%5D%20R.E.P.O.%3A%20"));
        assert!(url.contains("&version=0.2.0"));
    }

    #[test]
    fn suggests_a_mod_with_its_store_page() {
        let game = GameInfo {
            name: "Ægis & Co".into(),
            engine: "unreal".into(),
            steam_app_id: Some(10),
        };
        let url = url("mod", Some(&game), "0.2.0").unwrap();
        assert!(url.contains("game=%C3%86gis%20%26%20Co"));
        assert!(url.contains("store=https%3A%2F%2Fstore.steampowered.com%2Fapp%2F10"));
    }

    #[test]
    fn general_feedback_needs_no_game() {
        assert_eq!(
            url("idea", None, "0.2.0").unwrap(),
            "https://github.com/Tinkes-Productions/Zazam/discussions/new?category=ideas"
        );
        assert!(url("other", None, "0.2.0").is_err());
    }
}
