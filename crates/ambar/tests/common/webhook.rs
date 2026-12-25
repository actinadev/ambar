//! Stands in for Discord: a webhook on loopback that remembers what is posted. Only builds with
//! debug assertions accept such an address.

use serde_json::Value;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// The secret part of every address. It must not appear in any output.
pub const TOKEN: &str = "s3cret-T0ken_x";

pub struct Webhook {
    pub url: String,
    seen: Arc<Mutex<Vec<Value>>>,
}

impl Webhook {
    /// `answer` gets the number of the request, from 0, and returns the status and body of the reply. It may block.
    pub fn start(answer: impl Fn(usize) -> (u16, String) + Send + 'static) -> Webhook {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let path = format!("/api/webhooks/123456/{TOKEN}");
        let url = format!("http://{}{path}", listener.local_addr().unwrap());
        let seen = Arc::new(Mutex::new(Vec::new()));
        let s = seen.clone();
        std::thread::spawn(move || {
            for (n, stream) in listener.incoming().enumerate() {
                let mut stream = stream.unwrap();
                s.lock().unwrap().push(read(&stream, &path));
                let (status, body) = answer(n);
                let _ = write!(
                    stream,
                    "HTTP/1.1 {status} X\r\nLocation: http://127.0.0.1:1/\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
                    body.len()
                );
            }
        });
        Webhook { url, seen }
    }

    pub fn seen(&self) -> Vec<Value> {
        self.seen.lock().unwrap().clone()
    }

    /// Everything posted so far, once that is at least `n` messages.
    pub fn wait(&self, n: usize) -> Vec<Value> {
        let start = Instant::now();
        while self.seen().len() < n {
            assert!(start.elapsed() < Duration::from_secs(20), "only {:?}", self.seen());
            std::thread::sleep(Duration::from_millis(5));
        }
        self.seen()
    }
}

/// The body of one request, or what is wrong with it.
fn read(stream: &TcpStream, path: &str) -> Value {
    let mut r = BufReader::new(stream);
    let (mut head, mut len) = (String::new(), 0);
    loop {
        let start = head.len();
        if r.read_line(&mut head).unwrap_or(0) == 0 {
            return Value::from("cut off");
        }
        let line = head[start..].trim().to_ascii_lowercase();
        if let Some(n) = line.strip_prefix("content-length:") {
            len = n.trim().parse().unwrap();
        }
        if line.is_empty() {
            break;
        }
    }
    let mut body = vec![0; len];
    r.read_exact(&mut body).unwrap();
    if !head.starts_with(&format!("POST {path} HTTP/1.1\r\n")) {
        return Value::from(head);
    }
    serde_json::from_slice(&body).unwrap()
}

pub fn title(m: &Value) -> &str {
    m["embeds"][0]["title"].as_str().unwrap()
}
