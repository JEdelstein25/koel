use std::collections::{HashMap, VecDeque};
use std::io;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex};

use app::services::network::{Lookup, Resolver, is_public_ip};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

pub const PUBLIC: &str = "93.184.215.14";

pub fn ip(text: &str) -> IpAddr {
    text.parse().unwrap()
}

/// A resolver that answers from a table instead of DNS, the way the PHP tests mock `Network`.
#[derive(Clone, Default)]
pub struct Stub {
    answers: Arc<Mutex<HashMap<String, VecDeque<Vec<IpAddr>>>>>,
    fallback: Option<Vec<IpAddr>>,
    trusted: Vec<IpAddr>,
    lookups: Arc<Mutex<Vec<String>>>,
}

impl Stub {
    /// Answers every host with one public address, like the PHP tests' `FakeNetwork`.
    pub fn public() -> Self {
        Self {
            fallback: Some(vec![ip(PUBLIC)]),
            ..Self::default()
        }
    }

    /// Answers `host` with each answer in turn, repeating the last.
    pub fn answer(self, host: &str, answers: &[&[&str]]) -> Self {
        let answers = answers
            .iter()
            .map(|ips| ips.iter().map(|text| ip(text)).collect())
            .collect();
        self.answers.lock().unwrap().insert(host.to_owned(), answers);
        self
    }

    /// Treats `address` as public, to let a loopback fixture server through.
    pub fn trust(mut self, address: &str) -> Self {
        self.trusted.push(ip(address));
        self
    }

    pub fn lookups(&self) -> Vec<String> {
        self.lookups.lock().unwrap().clone()
    }
}

impl Resolver for Stub {
    fn lookup<'a>(&'a self, host: &'a str) -> Lookup<'a> {
        self.lookups.lock().unwrap().push(host.to_owned());
        let mut answers = self.answers.lock().unwrap();
        let answer = match answers.get_mut(host) {
            Some(queue) if queue.len() > 1 => queue.pop_front(),
            Some(queue) => queue.front().cloned(),
            None => self.fallback.clone(),
        };

        Box::pin(async move { answer.ok_or_else(|| io::Error::from(io::ErrorKind::NotFound)) })
    }

    fn is_public(&self, ip: IpAddr) -> bool {
        self.trusted.contains(&ip) || is_public_ip(ip)
    }
}

/// An HTTP server on a loopback address that sends every request the same response.
pub struct Fixture {
    pub address: SocketAddr,
    pub requests: Arc<Mutex<Vec<String>>>,
}

impl Fixture {
    pub async fn start(ip: &str, port: u16, response: String) -> Self {
        Self::serve(ip, port, move |_| response.clone()).await
    }

    /// Answers each request with what `respond` returns for its head (request line and headers).
    pub async fn serve(ip: &str, port: u16, respond: impl Fn(&str) -> String + Send + 'static) -> Self {
        let listener = TcpListener::bind((ip, port)).await.unwrap();
        let address = listener.local_addr().unwrap();
        let requests = Arc::new(Mutex::new(Vec::new()));
        let log = Arc::clone(&requests);

        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let mut head = Vec::new();
                let mut buffer = [0; 1024];
                while !head.ends_with(b"\r\n\r\n") {
                    match stream.read(&mut buffer).await {
                        Ok(0) | Err(_) => break,
                        Ok(read) => head.extend_from_slice(&buffer[..read]),
                    }
                }
                let head = String::from_utf8_lossy(&head).into_owned();
                let response = respond(&head);
                log.lock().unwrap().push(head);
                let _ = stream.write_all(response.as_bytes()).await;
                let _ = stream.shutdown().await;
            }
        });

        Self { address, requests }
    }

    pub fn url(&self, host: &str) -> String {
        format!("http://{host}:{}/", self.address.port())
    }

    pub fn hits(&self) -> usize {
        self.requests.lock().unwrap().len()
    }
}

pub fn ok(body: &str) -> String {
    format!(
        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
}

pub fn found(location: &str) -> String {
    format!("HTTP/1.1 302 Found\r\nLocation: {location}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
}
