//! TLauncher accounts (tlauncher.org). Its API is undocumented: Yggdrasil-shaped requests, whose
//! refusals come with HTTP 200 and an `error` field. TLauncher has no session service, so its
//! token joins no server and is never handed to the game; it only renews the sign-in here.
//! Passwords are used for one request only.
use super::*;

const AUTH: &str = "https://auth.tlauncher.org/skin/authentication";
const TEXTURES: &str = "https://auth.tlauncher.org/skin/profile/texture/login";
const SKIN_HOST: &str = "auth.tlauncher.org/";
const RENEW_AFTER: u64 = 24 * 3600;
const REFUSED: &str = "starling.account.error.tlauncher_refused";
const CHANGED: &str = "starling.account.error.tlauncher_changed";
const UNAVAILABLE: &str = "starling.account.error.tlauncher_unavailable";

fn agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(15))
        .redirects(0)
        .user_agent(&format!("starling/{}", env!("CARGO_PKG_VERSION")))
        .build()
}

fn exchange(endpoint: &str, body: Value) -> Result<Value, String> {
    // Whatever fails on the way (no answer, no JSON) reads the same to the player.
    let (status, value) = send(agent().post(endpoint), Some(Body::Json(body)), "TLauncher")
        .map_err(|_| UNAVAILABLE)?;
    if value["error"] == "ForbiddenOperationException" {
        return Err(REFUSED.into());
    }
    match status {
        200 if value.get("error").is_none_or(Value::is_null) => Ok(value),
        400 | 401 | 403 => Err(REFUSED.into()),
        429 => Err("starling.account.error.tlauncher_limit".into()),
        _ => Err(UNAVAILABLE.into()),
    }
}

fn decode(value: &Value, client: &str) -> Result<(Account, Secrets), String> {
    let profile = &value["selectedProfile"];
    let uuid = str_field(profile, "id")
        .unwrap_or_default()
        .replace('-', "")
        .to_lowercase();
    let name = str_field(profile, "name").unwrap_or_default();
    if uuid.len() != 32
        || !uuid.bytes().all(|b| b.is_ascii_hexdigit())
        || !valid_offline_name(&name)
    {
        return Err("starling.account.error.tlauncher_profile".into());
    }
    let token = str_field(value, "accessToken")
        .filter(|t| !t.is_empty())
        .ok_or("starling.account.error.tlauncher_session")?;
    Ok((
        Account {
            provider: Provider::Tlauncher,
            uuid,
            name,
            skin: None,
            cape: None,
        },
        Secrets {
            provider: Provider::Tlauncher,
            // The client token a refresh has to repeat: TLauncher's, when it names its own.
            refresh_token: str_field(value, "clientToken")
                .filter(|t| !t.is_empty())
                .unwrap_or_else(|| client.into()),
            minecraft_token: token,
            minecraft_expires_at: now() + RENEW_AFTER,
            xuid: None,
        },
    ))
}

pub fn authenticate(username: &str, password: &str) -> Result<(Account, Secrets), String> {
    let (mut account, secrets) = authenticate_with(AUTH, username, password)?;
    update_skin(TEXTURES, &mut account);
    Ok((account, secrets))
}
fn authenticate_with(
    base: &str,
    username: &str,
    password: &str,
) -> Result<(Account, Secrets), String> {
    if username.trim().is_empty() || password.is_empty() {
        return Err("starling.account.error.tlauncher_credentials".into());
    }
    let mut random = [0u8; 16];
    getrandom::fill(&mut random).map_err(|_| "starling.account.error.ely_random")?;
    let client: String = random.iter().map(|b| format!("{b:02x}")).collect();
    let value = exchange(
        &format!("{base}/authenticate"),
        json!({
            "agent": {"name": "Minecraft", "version": 1},
            "username": username.trim(), "password": password, "clientToken": client,
            "requestUser": true,
        }),
    )?;
    decode(&value, &client)
}

fn refresh_with(
    base: &str,
    account: &Account,
    secrets: &Secrets,
) -> Result<(Account, Secrets), String> {
    let value = exchange(
        &format!("{base}/refresh"),
        json!({
            "accessToken": secrets.minecraft_token, "clientToken": secrets.refresh_token,
            "requestUser": true,
        }),
    )?;
    let (renewed, secrets) = decode(&value, &secrets.refresh_token)?;
    if renewed.uuid != account.uuid {
        return Err(CHANGED.into());
    }
    Ok((renewed, secrets))
}

/// Renewed once a day. Nothing the game plays needs the token, so a TLauncher that doesn't answer
/// leaves the profile playing as it was; only a refusal asks for a new sign-in.
pub(super) fn fresh(account: &Account, secrets: Secrets) -> Result<(Account, Secrets), String> {
    fresh_with(AUTH, TEXTURES, account, secrets)
}
fn fresh_with(
    base: &str,
    textures: &str,
    account: &Account,
    secrets: Secrets,
) -> Result<(Account, Secrets), String> {
    if secrets.minecraft_expires_at > now() {
        return Ok((account.clone(), secrets));
    }
    match refresh_with(base, account, &secrets) {
        Ok((mut renewed, secrets)) => {
            renewed.skin = account.skin.clone();
            update_skin(textures, &mut renewed);
            Ok((renewed, secrets))
        }
        Err(e) if e == REFUSED || e == CHANGED => Err(e),
        Err(_) => Ok((account.clone(), secrets)),
    }
}

/// The skin TLauncher shows for the account's name; what was known stays when it doesn't answer.
fn update_skin(textures: &str, account: &mut Account) {
    let url = format!("{textures}/{}", account.name);
    let Ok((200, value)) = send(agent().get(&url), None, "TLauncher skins") else {
        return;
    };
    account.skin = str_field(&value["SKIN"], "url")
        .and_then(|url| skin_url(&url))
        .map(|url| {
            let model = if value["SKIN"]["metadata"]["model"] == "slim" {
                "slim"
            } else {
                "classic"
            };
            (versioned(url), model.into())
        });
}

/// A skin's URL on https, from TLauncher's own host only.
fn skin_url(url: &str) -> Option<String> {
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))?;
    rest.starts_with(SKIN_HOST)
        .then(|| format!("https://{rest}"))
}

/// A skin's file keeps its name when the player changes it, and the game keeps downloads by name:
/// the file's ETag goes in the URL (`skins::texture_hash` reads it), so a new skin is a new one.
fn versioned(url: String) -> String {
    // A query no cache on the way has seen: the file as it is now.
    let etag = agent()
        .head(&format!("{url}?v={}", now()))
        .call()
        .ok()
        .and_then(|r| r.header("etag").map(str::to_owned))
        .map(|tag| {
            tag.trim_start_matches("W/")
                .chars()
                .filter(char::is_ascii_alphanumeric)
                .take(64)
                .collect::<String>()
        })
        .filter(|tag| !tag.is_empty());
    match etag {
        Some(tag) => format!("{url}?v={tag}"),
        None => url,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Read, Write};

    /// Answers one request per entry with HTTP `status` and `body`, and returns what was asked:
    /// the request line and its JSON.
    fn serve(
        answers: Vec<(u16, Value)>,
    ) -> (String, std::thread::JoinHandle<Vec<(String, Value)>>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            answers
                .into_iter()
                .map(|(status, body)| {
                    let (mut stream, _) = listener.accept().unwrap();
                    stream
                        .set_read_timeout(Some(Duration::from_secs(5)))
                        .unwrap();
                    let mut reader = BufReader::new(stream.try_clone().unwrap());
                    let mut line = String::new();
                    reader.read_line(&mut line).unwrap();
                    let mut length = 0;
                    loop {
                        let mut header = String::new();
                        reader.read_line(&mut header).unwrap();
                        if header == "\r\n" {
                            break;
                        }
                        if let Some((name, value)) = header.split_once(':')
                            && name.eq_ignore_ascii_case("content-length")
                        {
                            length = value.trim().parse::<usize>().unwrap();
                        }
                    }
                    let mut bytes = vec![0; length];
                    reader.read_exact(&mut bytes).unwrap();
                    let body = body.to_string();
                    write!(stream, "HTTP/1.1 {status} Result\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
                    (
                        line.trim_end().to_owned(),
                        serde_json::from_slice(&bytes).unwrap_or_default(),
                    )
                })
                .collect()
        });
        (base, server)
    }
    fn signed_in(token: &str) -> Value {
        json!({"accessToken": token, "clientToken": "client",
            "selectedProfile": {"id": "01234567-89AB-cdef-0123-456789abcdef", "name": "Player"}})
    }
    fn expired(mut secrets: Secrets) -> Secrets {
        secrets.minecraft_expires_at = 0;
        secrets
    }

    #[test]
    fn a_refusal_with_status_200_is_no_sign_in_and_a_sign_in_renews_without_the_password() {
        let refusal =
            json!({"error": "ForbiddenOperationException", "errorMessage": "Invalid credentials."});
        let (base, server) = serve(vec![
            (200, refusal),
            (200, signed_in("access-1")),
            (200, signed_in("access-2")),
            (200, json!({})),
        ]);
        assert_eq!(
            authenticate_with(&base, "Player", "wrong").unwrap_err(),
            REFUSED
        );
        let (account, secrets) = authenticate_with(&base, " Player ", "secret").unwrap();
        assert_eq!(account.uuid, "0123456789abcdef0123456789abcdef");
        assert_eq!(account.key(), "tl0123456789abcdef0123456789abcdef");
        let (_, renewed) = fresh_with(&base, &base, &account, expired(secrets)).unwrap();
        assert_eq!(renewed.access_token(), "access-2");
        let asked = server.join().unwrap();
        assert_eq!(asked[1].0, "POST /authenticate HTTP/1.1");
        assert_eq!(asked[1].1["username"], "Player");
        assert_eq!(asked[1].1["password"], "secret");
        assert_eq!(asked[2].0, "POST /refresh HTTP/1.1");
        assert_eq!(asked[2].1["accessToken"], "access-1");
        assert_eq!(asked[2].1["clientToken"], "client");
        assert!(asked[2].1.get("password").is_none());
        assert_eq!(asked[3].0, "GET /Player HTTP/1.1");
    }

    #[test]
    fn an_unreachable_tlauncher_keeps_the_profile_and_a_refusal_ends_it() {
        let (account, secrets) = decode(&signed_in("access-1"), "client").unwrap();
        let secrets = expired(secrets);
        let refusal =
            json!({"error": "ForbiddenOperationException", "errorMessage": "Invalid token."});
        let (base, server) = serve(vec![(503, json!({})), (200, refusal)]);
        let (kept, same) = fresh_with(&base, &base, &account, secrets.clone()).unwrap();
        assert_eq!(kept, account);
        assert_eq!(same.access_token(), "access-1");
        assert_eq!(
            fresh_with(&base, &base, &account, secrets).unwrap_err(),
            REFUSED
        );
        server.join().unwrap();
    }

    #[test]
    fn skins_come_on_https_from_tlauncher_only() {
        assert_eq!(
            skin_url("http://auth.tlauncher.org/skin/fileservice/skins/skin_a.png").as_deref(),
            Some("https://auth.tlauncher.org/skin/fileservice/skins/skin_a.png")
        );
        for other in [
            "https://example.com/auth.tlauncher.org/a.png",
            "https://auth.tlauncher.org.example.com/a.png",
            "https://user@auth.tlauncher.org/a.png",
            "file://auth.tlauncher.org/a.png",
        ] {
            assert_eq!(skin_url(other), None, "{other}");
        }
    }

    /// The real service, with the account in `TLAUNCHER_USER` and `TLAUNCHER_PASSWORD`. Prints
    /// nothing of the account.
    #[test]
    #[ignore = "signs in to tlauncher.org with a real account"]
    fn live_sign_in_and_renewal() {
        let var = |name| std::env::var(name).unwrap_or_else(|_| panic!("{name} is not set"));
        let (account, secrets) =
            authenticate(&var("TLAUNCHER_USER"), &var("TLAUNCHER_PASSWORD")).unwrap();
        let before = account.uuid.clone();
        let (renewed, _) = fresh(&account, expired(secrets)).unwrap();
        assert!(renewed.uuid == before, "the renewal changed the profile");
        eprintln!("signed in and renewed; skin: {}", renewed.skin.is_some());
    }
}
