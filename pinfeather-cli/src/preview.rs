use std::{
    fs::OpenOptions,
    os::windows::{fs::OpenOptionsExt, io::IntoRawHandle},
    time::Duration,
};

use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::windows::named_pipe::NamedPipeClient,
    time::{sleep, timeout},
};
use uuid::{Uuid, Variant, Version};
use windows_sys::Win32::{
    Foundation::ERROR_PIPE_BUSY,
    Storage::FileSystem::{
        FILE_FLAG_OVERLAPPED, FILE_GENERIC_READ, FILE_WRITE_ATTRIBUTES, FILE_WRITE_DATA,
        FILE_WRITE_EA, SECURITY_IDENTIFICATION,
    },
};

const LIMIT: u64 = 8 * 1024 * 1024;
const UNAVAILABLE: &str = "Shared collection unavailable. Check Pinfeather and the current share.";
const INVALID: &str = "Invalid response from Pinfeather.";

// Keep the secret out of Debug, CLI arguments, diagnostics and tool schemas.
pub struct Credential {
    path: String,
    secret: String,
}

pub enum Query {
    List,
    Read(Uuid),
    Markdown(Uuid),
}

pub fn parse_id(id: &str) -> Option<Uuid> {
    if id.len() != 36 {
        return None;
    }
    Uuid::try_parse(id).ok()
}

fn valid_component(s: &str) -> bool {
    s.len() == 32
        && Uuid::try_parse(s).is_ok_and(|id| {
            id.get_version() == Some(Version::Random)
                && id.get_variant() == Variant::RFC4122
                && id.simple().to_string() == s
        })
}

impl Credential {
    pub fn parse(token: String) -> Option<Self> {
        let (pipe, secret) = token.split_once('.')?;
        if !valid_component(pipe) || !valid_component(secret) {
            return None;
        }
        Some(Self {
            path: format!(r"\\.\pipe\pinfeather-preview-{pipe}"),
            secret: secret.to_owned(),
        })
    }

    async fn connect(&self) -> Result<NamedPipeClient, &'static str> {
        loop {
            // Match the host ACL. GENERIC_WRITE would request FILE_CREATE_PIPE_INSTANCE.
            let file = OpenOptions::new()
                .access_mode(
                    FILE_GENERIC_READ | FILE_WRITE_DATA | FILE_WRITE_EA | FILE_WRITE_ATTRIBUTES,
                )
                .security_qos_flags(SECURITY_IDENTIFICATION)
                .custom_flags(FILE_FLAG_OVERLAPPED)
                .open(&self.path);
            match file {
                Ok(file) => {
                    // SAFETY: this is an exclusively owned, overlapped pipe handle.
                    // into_raw_handle transfers ownership to Tokio exactly once.
                    return unsafe { NamedPipeClient::from_raw_handle(file.into_raw_handle()) }
                        .map_err(|_| UNAVAILABLE);
                }
                Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY as i32) => {
                    sleep(Duration::from_millis(20)).await;
                }
                Err(_) => return Err(UNAVAILABLE),
            }
        }
    }

    pub async fn request(&self, query: Query) -> Result<String, &'static str> {
        let (op, id) = match query {
            Query::List => ("list", None),
            Query::Read(id) => ("read", Some(id.to_string())),
            Query::Markdown(id) => ("markdown", Some(id.to_string())),
        };
        let mut request =
            serde_json::to_vec(&serde_json::json!({"secret":self.secret,"op":op,"id":id}))
                .map_err(|_| INVALID)?;
        request.push(b'\n');
        // One deadline includes waiting for the single host instance. Never replay a write.
        let bytes = timeout(Duration::from_secs(5), async {
            let mut pipe = self.connect().await?;
            pipe.write_all(&request).await.map_err(|_| UNAVAILABLE)?;
            let mut bytes = Vec::new();
            BufReader::new(pipe.take(LIMIT))
                .read_until(b'\n', &mut bytes)
                .await
                .map_err(|_| UNAVAILABLE)?;
            if bytes.last() != Some(&b'\n') {
                return Err(INVALID);
            }
            Ok(bytes)
        })
        .await
        .map_err(|_| "Pinfeather request timed out.")??;
        decode(&bytes, query)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Reply<'a> {
    ok: bool,
    #[serde(borrow)]
    data: &'a RawValue,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Summary {
    id: String,
    name: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Text {
    id: String,
    name: String,
    text: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Markdown {
    id: String,
    name: String,
    markdown: String,
}

// Serde also decodes positional arrays as structs. The pipe only accepts JSON objects.
fn object<'a, T: Deserialize<'a>>(json: &'a str) -> Result<T, &'static str> {
    if !json.trim_start().starts_with('{') {
        return Err(INVALID);
    }
    serde_json::from_str(json).map_err(|_| UNAVAILABLE)
}

fn check_name(name: &str) -> Result<(), &'static str> {
    if name.trim().is_empty() || name.chars().count() > 80 {
        return Err(INVALID);
    }
    Ok(())
}

fn decode(bytes: &[u8], query: Query) -> Result<String, &'static str> {
    // Never forward arbitrary host diagnostics or data from an unsuccessful reply.
    let reply: Reply = object(std::str::from_utf8(bytes).map_err(|_| INVALID)?)?;
    if !reply.ok {
        return Err(UNAVAILABLE);
    }
    let raw = reply.data.get();
    match query {
        Query::List => {
            // Each token grants access to one snapshot only.
            let [entry]: [&RawValue; 1] = serde_json::from_str(raw).map_err(|_| INVALID)?;
            let data: Summary = object(entry.get())?;
            check_name(&data.name)?;
            parse_id(&data.id).ok_or(INVALID)?;
            serde_json::to_string(&[data])
        }
        Query::Read(id) => {
            let data: Text = object(raw)?;
            check_name(&data.name)?;
            if parse_id(&data.id) != Some(id) {
                return Err(INVALID);
            }
            serde_json::to_string(&data)
        }
        Query::Markdown(id) => {
            let data: Markdown = object(raw)?;
            check_name(&data.name)?;
            if parse_id(&data.id) != Some(id) {
                return Err(INVALID);
            }
            serde_json::to_string(&data)
        }
    }
    .map_err(|_| INVALID)
}
