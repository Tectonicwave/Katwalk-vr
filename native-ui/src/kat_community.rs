//! Guest-only community reads and pure data parsers.
use crate::community_art::ArtUrl;
use serde_json::{Map, Value};
use std::fmt;
use std::process::Command;

pub(crate) const MAX_COMMUNITY_RESPONSE: usize = 8 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq)]
pub struct GameCategory {
    pub id: i32,
    pub name: String,
    pub sort: i32,
    pub games: Vec<GameEntry>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct GameEntry {
    pub id: String,
    pub name: String,
    pub description: Option<String>,
    pub developer: Option<String>,
    pub recommendation: Option<f32>,
    pub image_url: Option<ArtUrl>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct HelpEntry {
    pub id: i32,
    pub title: String,
    pub published: Option<String>,
    pub enabled: i32,
    pub content: Option<String>,
    pub sections: Vec<HelpSection>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct HelpSection {
    pub content: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct NotificationEntry {
    pub id: String,
    pub title: String,
    pub subtitle: String,
    pub created: String,
    pub device_type: i32,
    pub forced: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CommunityError {
    Transport,
    Http(u16),
    Refused,
    ServiceRejected,
    InvalidResponse,
    ResponseTooLarge,
}

impl fmt::Display for CommunityError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Transport => f.write_str("Community service connection failed."),
            Self::Http(status) => write!(f, "Community service returned HTTP {status}."),
            Self::Refused => f.write_str("Community service refused guest access."),
            Self::ServiceRejected => f.write_str("Community service rejected the request."),
            Self::InvalidResponse => {
                f.write_str("Community service returned an unexpected response.")
            }
            Self::ResponseTooLarge => {
                f.write_str("Community service response exceeded the size limit.")
            }
        }
    }
}
impl std::error::Error for CommunityError {}

mod parsing {
    use super::*;
    type Result<T> = std::result::Result<T, CommunityError>;
    fn envelope(body: &[u8]) -> Result<Value> {
        if body.len() > MAX_COMMUNITY_RESPONSE {
            return Err(CommunityError::ResponseTooLarge);
        }
        let value: Value =
            serde_json::from_slice(body).map_err(|_| CommunityError::InvalidResponse)?;
        let code = value.get("code").ok_or(CommunityError::InvalidResponse)?;
        // Official code uses JToken.ToString() followed by Int32.Parse.
        let code = integer_token(code)?;
        if code != 20000 {
            return Err(CommunityError::ServiceRejected);
        }
        let data = value.get("data").ok_or(CommunityError::InvalidResponse)?;
        if !data.is_array() {
            return Err(CommunityError::InvalidResponse);
        }
        Ok(value)
    }

    fn entries(value: &Value) -> Result<&[Value]> {
        value
            .as_array()
            .map(Vec::as_slice)
            .ok_or(CommunityError::InvalidResponse)
    }
    fn object(value: &Value) -> Result<&Map<String, Value>> {
        value.as_object().ok_or(CommunityError::InvalidResponse)
    }
    fn required<'a>(obj: &'a Map<String, Value>, field: &str) -> Result<&'a Value> {
        obj.get(field).ok_or(CommunityError::InvalidResponse)
    }
    fn string(obj: &Map<String, Value>, field: &str) -> Result<String> {
        required(obj, field)?
            .as_str()
            .map(str::to_owned)
            .ok_or(CommunityError::InvalidResponse)
    }
    fn optional_string(obj: &Map<String, Value>, field: &str) -> Result<Option<String>> {
        match obj.get(field) {
            None | Some(Value::Null) => Ok(None),
            Some(Value::String(text)) => Ok(Some(text.clone())),
            _ => Err(CommunityError::InvalidResponse),
        }
    }
    fn integer_token(value: &Value) -> Result<i32> {
        match value {
            Value::Number(n) => n.as_i64().and_then(|n| i32::try_from(n).ok()),
            Value::String(s) => s.trim().parse().ok(),
            _ => None,
        }
        .ok_or(CommunityError::InvalidResponse)
    }
    fn integer(obj: &Map<String, Value>, field: &str) -> Result<i32> {
        integer_token(required(obj, field)?)
    }
    fn recommendation(obj: &Map<String, Value>) -> Result<Option<f32>> {
        match obj.get("recommendedValue") {
            None | Some(Value::Null) => Ok(None),
            Some(value) => {
                let value = match value {
                    Value::Number(number) => number.as_f64().map(|n| n as f32),
                    Value::String(text) => text.parse::<f32>().ok(),
                    _ => None,
                }
                .filter(|n| n.is_finite())
                .ok_or(CommunityError::InvalidResponse)?;
                Ok(Some(value))
            }
        }
    }

    /// Parse a catalogue response without network access. Shape:
    /// data: List<GameInfoModel>, lists: List<GameList>.
    pub(crate) fn parse_games(body: &[u8]) -> Result<Vec<GameCategory>> {
        let envelope = envelope(body)?;
        entries(&envelope["data"])?
            .iter()
            .map(|value| {
                let category = object(value)?;
                let games = entries(required(category, "lists")?)?
                    .iter()
                    .map(|value| {
                        let game = object(value)?;
                        Ok(GameEntry {
                            id: string(game, "gameId")?,
                            name: string(game, "gameName")?,
                            description: optional_string(game, "gameDescription")?,
                            developer: optional_string(game, "developer")?,
                            recommendation: recommendation(game)?,
                            image_url: game
                                .get("gameIcon")
                                .and_then(Value::as_str)
                                .and_then(ArtUrl::parse),
                        })
                    })
                    .collect::<Result<Vec<_>>>()?;
                Ok(GameCategory {
                    id: integer(category, "gameCategoryId")?,
                    name: string(category, "gameCategoryName")?,
                    sort: integer(category, "sort")?,
                    games,
                })
            })
            .collect()
    }

    /// Parse help metadata; sections contain text only. No links or images fetched.
    pub(crate) fn parse_help(body: &[u8]) -> Result<Vec<HelpEntry>> {
        let envelope = envelope(body)?;
        entries(&envelope["data"])?
            .iter()
            .map(|value| {
                let entry = object(value)?;
                let sections = match entry.get("installationContent") {
                    None | Some(Value::Null) => Vec::new(),
                    Some(value) => entries(value)?
                        .iter()
                        .map(|value| {
                            Ok(HelpSection {
                                content: optional_string(object(value)?, "content")?,
                            })
                        })
                        .collect::<Result<Vec<_>>>()?,
                };
                Ok(HelpEntry {
                    id: integer(entry, "Id")?,
                    title: string(entry, "installationTitle")?,
                    published: optional_string(entry, "publishTime")?,
                    enabled: integer(entry, "isEnabled")?,
                    content: optional_string(entry, "content")?,
                    sections,
                })
            })
            .collect()
    }

    /// Parse public notification summaries; no archive or remote content is fetched.
    pub(crate) fn parse_notifications(body: &[u8]) -> Result<Vec<NotificationEntry>> {
        let envelope = envelope(body)?;
        entries(&envelope["data"])?
            .iter()
            .map(|value| {
                let entry = object(value)?;
                // Official Messages_Update converts messageId via JToken.ToString().
                let id = match required(entry, "messageId")? {
                    Value::String(s) => s.clone(),
                    Value::Number(n) => n.to_string(),
                    _ => return Err(CommunityError::InvalidResponse),
                };
                let forced = match required(entry, "forced")? {
                    Value::Bool(b) => *b,
                    Value::String(s) if s.eq_ignore_ascii_case("true") => true,
                    Value::String(s) if s.eq_ignore_ascii_case("false") => false,
                    _ => return Err(CommunityError::InvalidResponse),
                };
                Ok(NotificationEntry {
                    id,
                    title: string(entry, "messageTitle")?,
                    subtitle: string(entry, "messageSubtitle")?,
                    created: string(entry, "createTime")?,
                    device_type: integer(entry, "deviceType")?,
                    forced,
                })
            })
            .collect()
    }
}
pub(crate) use parsing::{parse_games, parse_help, parse_notifications};

const GAMES: &str = "https://gatewayservice.katvr.com/api/v1/game/categoryLists";
const HELP: &str = "https://gatewayservice.katvr.com/api/v1/gateway/installationInstructions";
const NOTIFICATIONS: &str = "https://gatewayservice.katvr.com/api/v1/gateway/deviceMessages";
const MAX_RESPONSE: usize = MAX_COMMUNITY_RESPONSE;

type Result<T> = std::result::Result<T, CommunityError>;

/// Blocking, one ordinary guest GET. Call from a background worker on explicit
/// refresh, not the UI render loop. No retries, redirects, or response logging.
pub fn fetch_games() -> Result<Vec<GameCategory>> {
    parse_games(&get(GAMES)?)
}

/// Blocking guest GET. The UI may choose entries with enabled != 0.
pub fn fetch_help() -> Result<Vec<HelpEntry>> {
    parse_help(&get(HELP)?)
}

/// Blocking guest GET. Device-specific visibility and any local read markers
/// belong to the UI. The forced flag is metadata; no popup or action is triggered.
pub fn fetch_notifications() -> Result<Vec<NotificationEntry>> {
    parse_notifications(&get(NOTIFICATIONS)?)
}

fn curl_args(url: &'static str) -> Vec<&'static str> {
    vec![
        "-q", // first: disable user curl configuration, including custom credentials
        "--silent",
        "--show-error",
        "--fail",
        "--proto",
        "=https",
        "--proto-redir",
        "=https",
        "--max-redirs",
        "0",
        "--connect-timeout",
        "10",
        "--max-time",
        "60",
        "--max-filesize",
        "8388608",
        "--request",
        "GET",
        "--header",
        "Content-Type: application/json",
        "--write-out",
        "\n%{http_code}",
        "--url",
        url,
    ]
}

fn get(url: &'static str) -> Result<Vec<u8>> {
    let output = Command::new("curl")
        .args(curl_args(url))
        .output()
        .map_err(|_| CommunityError::Transport)?;
    // Never forward server content, curl stderr, paths or environment in errors.
    if output.stdout.len() > MAX_RESPONSE + 4 {
        return Err(CommunityError::ResponseTooLarge);
    }
    let code = output.status.code();
    if code == Some(63) {
        return Err(CommunityError::ResponseTooLarge);
    }
    let (body, status) = split_http(&output.stdout)?;
    if status == 401 || status == 403 {
        return Err(CommunityError::Refused);
    }
    if status == 0 || (!output.status.success() && status == 200) {
        return Err(CommunityError::Transport);
    }
    if status != 200 {
        return Err(CommunityError::Http(status));
    }
    if !output.status.success() {
        return Err(CommunityError::Transport);
    }
    Ok(body.to_vec())
}

fn split_http(output: &[u8]) -> Result<(&[u8], u16)> {
    let (body, code) = output
        .split_last_chunk::<4>()
        .ok_or(CommunityError::Transport)?;
    if code[0] != b'\n' || !code[1..].iter().all(u8::is_ascii_digit) {
        return Err(CommunityError::Transport);
    }
    let status = u16::from(code[1] - b'0') * 100
        + u16::from(code[2] - b'0') * 10
        + u16::from(code[3] - b'0');
    if body.len() > MAX_RESPONSE {
        return Err(CommunityError::ResponseTooLarge);
    }
    Ok((body, status))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn catalogue_preserves_categories_and_text() {
        let data =
            br#"{"code":20000,"data":[{"gameCategoryId":2,"gameCategoryName":"Steam","sort":1,
            "lists":[{"gameId":"42","gameName":"Example","gameDescription":"Description",
            "developer":"Studio","recommendedValue":4.5,"gameIcon":"ignored"}]}]}"#;
        let categories = parse_games(data).unwrap();
        assert_eq!(categories[0].name, "Steam");
        assert_eq!(categories[0].games[0].id, "42");
        assert_eq!(categories[0].games[0].recommendation, Some(4.5));
        assert!(categories[0].games[0].image_url.is_none());
    }
    #[test]
    fn help_metadata_and_sections() {
        let data = br#"{"code":"20000","data":[{"Id":1,"installationTitle":"Setup",
            "publishTime":"2025-09-17T12:00:00","isEnabled":1,"content":"Summary",
            "installationContent":[{"content":"Instructions","linkUrl":"ignored","imageUrl":"ignored"}]}]}"#;
        let help = parse_help(data).unwrap();
        assert_eq!(help[0].sections[0].content.as_deref(), Some("Instructions"));
        assert_eq!(help[0].enabled, 1);
    }
    #[test]
    fn notification_metadata_only() {
        let data = br#"{"code":20000,"data":[{"messageId":7,"messageTitle":"News",
            "messageSubtitle":"Details","createTime":"2025-09-17","deviceType":"2","forced":"False",
            "messageContentZIP":"ignored","messageContentImg":"ignored","messageUrl":"ignored"}]}"#;
        let notices = parse_notifications(data).unwrap();
        assert_eq!(notices[0].id, "7");
        assert_eq!(notices[0].device_type, 2);
        assert!(!notices[0].forced);
    }
    #[test]
    fn rejects_service_failure_and_malformed_shape() {
        assert_eq!(
            parse_games(br#"{"code":40001,"data":[]}"#),
            Err(CommunityError::ServiceRejected)
        );
        assert_eq!(
            parse_help(br#"{"code":20000,"data":null}"#),
            Err(CommunityError::InvalidResponse)
        );
        assert_eq!(
            parse_notifications(br#"{"code":20000,"data":[{}]}"#),
            Err(CommunityError::InvalidResponse)
        );
        assert_eq!(parse_games(br#"{"code":20000,"data":[{"gameCategoryId":1,"gameCategoryName":"x","sort":1,"lists":{}}]}"#), Err(CommunityError::InvalidResponse));
        assert!(
            parse_games(br#"{"code":20000,"data":[]}"#)
                .unwrap()
                .is_empty()
        );
    }
    #[test]
    fn catalogue_accepts_only_validated_art_urls() {
        let data = br#"{"code":20000,"data":[{"gameCategoryId":1,"gameCategoryName":"Native","sort":1,
          "lists":[{"gameId":"a","gameName":"A","gameIcon":"https://download.katvr.com/IOBusiness/gameIcon/a.png"},
          {"gameId":"b","gameName":"B","gameIcon":"https://127.0.0.1/a.jpg"},
          {"gameId":"c","gameName":"C","gameIcon":null}]}]}"#;
        let categories = parse_games(data).unwrap();
        let games = &categories[0].games;
        assert_eq!(
            games[0].image_url.as_ref().unwrap().as_str(),
            "https://download.katvr.com/IOBusiness/gameIcon/a.png"
        );
        assert!(games[1].image_url.is_none());
        assert!(games[2].image_url.is_none());
    }
    #[test]
    fn transport_flags_and_status_are_fixed() {
        for url in [GAMES, HELP, NOTIFICATIONS] {
            let args = curl_args(url);
            assert_eq!(args[0], "-q");
            assert!(args.windows(2).any(|pair| pair == ["--request", "GET"]));
            assert!(args.windows(2).any(|pair| pair == ["--proto", "=https"]));
            assert!(args.windows(2).any(|pair| pair == ["--max-redirs", "0"]));
            assert!(!args.iter().any(|arg| {
                ["-k", "--insecure", "-L", "--location", "--cookie", "--user"].contains(arg)
            }));
            assert_eq!(split_http(b"{}\n200"), Ok((&b"{}"[..], 200)));
            assert_eq!(split_http(b"\n403"), Ok((&b""[..], 403)));
            assert_eq!(split_http(b"invalid"), Err(CommunityError::Transport));
        }
    }
}
