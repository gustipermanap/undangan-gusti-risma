use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    path::PathBuf,
    sync::{Arc, RwLock},
    thread,
};

const INDEX_HTML: &[u8] = include_bytes!("../assets/index.html");
const COUPLE_JPG: &[u8] = include_bytes!("../assets/couple.jpg");

#[derive(Debug, Clone)]
struct Wish {
    name: String,
    status: String,
    guests: String,
    message: String,
}

impl Wish {
    fn to_json(&self) -> String {
        format!(
            r#"{{"name":"{}","status":"{}","guests":"{}","message":"{}"}}"#,
            escape_json(&self.name),
            escape_json(&self.status),
            escape_json(&self.guests),
            escape_json(&self.message),
        )
    }
}

fn escape_json(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {}
            c => out.push(c),
        }
    }
    out
}

fn wishes_to_json(wishes: &[Wish]) -> String {
    let items: Vec<String> = wishes.iter().map(Wish::to_json).collect();
    format!("[{}]", items.join(","))
}

fn extract_json_field(body: &str, key: &str) -> Option<String> {
    let pattern = format!("\"{}\"", key);
    let idx = body.find(&pattern)?;
    let rest = &body[idx + pattern.len()..];
    let colon = rest.find(':')?;
    let after_colon = rest[colon + 1..].trim_start();
    if !after_colon.starts_with('"') {
        return None;
    }
    let mut chars = after_colon[1..].chars();
    let mut value = String::new();
    let mut escaped = false;
    while let Some(c) = chars.next() {
        if escaped {
            match c {
                'n' => value.push('\n'),
                'r' => value.push('\r'),
                't' => value.push('\t'),
                '"' => value.push('"'),
                '\\' => value.push('\\'),
                other => value.push(other),
            }
            escaped = false;
        } else if c == '\\' {
            escaped = true;
        } else if c == '"' {
            return Some(value);
        } else {
            value.push(c);
        }
    }
    None
}

fn default_wishes() -> Vec<Wish> {
    vec![
        Wish {
            name: "Dimas & Nadia".to_string(),
            status: "Hadir".to_string(),
            guests: "2".to_string(),
            message: "Selamat menempuh hidup baru Gusti & Risma! Semoga selalu harmonis seperti nada jazz yang indah.".to_string(),
        },
        Wish {
            name: "Raka Pratama".to_string(),
            status: "Hadir".to_string(),
            guests: "1".to_string(),
            message: "Barakallahu lakuma. Semoga menjadi keluarga sakinah, mawaddah, warahmah!".to_string(),
        },
    ]
}

struct AppState {
    wishes: RwLock<Vec<Wish>>,
    storage_path: PathBuf,
}

impl AppState {
    fn new(storage_path: PathBuf) -> Self {
        Self {
            wishes: RwLock::new(default_wishes()),
            storage_path,
        }
    }

    fn persist(&self, wishes: &[Wish]) {
        let _ = fs::write(&self.storage_path, wishes_to_json(wishes));
    }
}

fn send_response(
    stream: &mut TcpStream,
    status: &str,
    content_type: &str,
    extra_headers: &str,
    body: &[u8],
) {
    let header = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n{extra_headers}\r\n",
        body.len()
    );
    let _ = stream.write_all(header.as_bytes());
    let _ = stream.write_all(body);
    let _ = stream.flush();
}

fn handle_client(mut stream: TcpStream, state: Arc<AppState>) {
    let mut reader = BufReader::new(match stream.try_clone() {
        Ok(s) => s,
        Err(_) => return,
    });

    let mut request_line = String::new();
    if reader.read_line(&mut request_line).is_err() || request_line.is_empty() {
        return;
    }

    let mut content_length: usize = 0;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).is_err() || line == "\r\n" || line == "\n" || line.is_empty() {
            break;
        }
        if let Some((k, v)) = line.split_once(':') {
            if k.eq_ignore_ascii_case("content-length") {
                content_length = v.trim().parse().unwrap_or(0);
            }
        }
    }

    let parts: Vec<&str> = request_line.split_whitespace().collect();
    if parts.len() < 2 {
        send_response(&mut stream, "400 Bad Request", "text/plain", "", b"Bad Request");
        return;
    }

    let method = parts[0];
    let path = parts[1].split('?').next().unwrap_or("/");

    match (method, path) {
        ("GET", "/") | ("GET", "/index.html") => {
            send_response(
                &mut stream,
                "200 OK",
                "text/html; charset=utf-8",
                "",
                INDEX_HTML,
            );
        }
        ("GET", "/assets/couple.jpg") | ("GET", "/favicon.ico") => {
            send_response(
                &mut stream,
                "200 OK",
                "image/jpeg",
                "Cache-Control: public, max-age=86400\r\n",
                COUPLE_JPG,
            );
        }
        ("GET", "/api/wishes") => {
            let json = state
                .wishes
                .read()
                .map(|w| wishes_to_json(&w))
                .unwrap_or_else(|_| "[]".to_string());
            send_response(
                &mut stream,
                "200 OK",
                "application/json; charset=utf-8",
                "",
                json.as_bytes(),
            );
        }
        ("POST", "/api/wishes") => {
            let mut body_buf = vec![0u8; content_length.min(16_384)];
            if reader.read_exact(&mut body_buf).is_err() {
                send_response(&mut stream, "400 Bad Request", "text/plain", "", b"Invalid body");
                return;
            }
            let body_str = String::from_utf8_lossy(&body_buf);
            let name = extract_json_field(&body_str, "name")
                .unwrap_or_default()
                .trim()
                .to_string();
            let message = extract_json_field(&body_str, "message")
                .unwrap_or_default()
                .trim()
                .to_string();

            if name.is_empty() || message.is_empty() {
                send_response(
                    &mut stream,
                    "400 Bad Request",
                    "application/json; charset=utf-8",
                    "",
                    br#"{"error":"Nama dan ucapan tidak boleh kosong."}"#,
                );
                return;
            }

            let status = match extract_json_field(&body_str, "status").as_deref() {
                Some("Berhalangan") => "Berhalangan".to_string(),
                _ => "Hadir".to_string(),
            };
            let guests = match extract_json_field(&body_str, "guests").as_deref() {
                Some("2") => "2".to_string(),
                _ => "1".to_string(),
            };

            let updated_json = if let Ok(mut guard) = state.wishes.write() {
                guard.insert(
                    0,
                    Wish {
                        name,
                        status,
                        guests,
                        message,
                    },
                );
                state.persist(&guard);
                wishes_to_json(&guard)
            } else {
                "[]".to_string()
            };

            send_response(
                &mut stream,
                "201 Created",
                "application/json; charset=utf-8",
                "",
                updated_json.as_bytes(),
            );
        }
        _ => {
            send_response(&mut stream, "404 Not Found", "text/plain", "", b"Not Found");
        }
    }
}

fn main() {
    let port: u16 = std::env::var("PORT")
        .ok()
        .and_then(|p| p.parse().ok())
        .unwrap_or(3000);
    let addr = format!("127.0.0.1:{port}");
    let listener = TcpListener::bind(&addr).expect("Gagal menjalankan server pada port tersebut");
    let state = Arc::new(AppState::new(PathBuf::from("wishes.json")));

    println!("Undangan Pernikahan Gusti & Risma (Rust) berjalan di http://{addr}");

    for stream in listener.incoming().flatten() {
        let state = Arc::clone(&state);
        thread::spawn(move || handle_client(stream, state));
    }
}
