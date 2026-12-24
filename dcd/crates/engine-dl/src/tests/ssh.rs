//! An SSH server with one file, for SFTP and SCP, that can fall silent where a
//! real one would answer. Just enough of the protocols for libssh2.

use std::io;
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use ring::aead::chacha20_poly1305_openssh::{OpeningKey, SealingKey, TAG_LEN};
use ring::agreement::{EphemeralPrivateKey, UnparsedPublicKey, X25519, agree_ephemeral};
use ring::digest::{Context, SHA256};
use ring::rand::SystemRandom;
use ring::signature::{Ed25519KeyPair, KeyPair};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};

/// Where the server stops answering. The connection stays open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Silent {
    Never,
    /// When the file is to be closed, or the channel.
    AtClose,
    /// After so many bytes of the file.
    After(usize),
}

pub struct Ssh {
    pub at: SocketAddr,
    /// The seed of its host key. It can be changed.
    pub key: Arc<AtomicU8>,
}

/// The host key made from this seed, as it is written into files.
pub fn host_key(seed: u8) -> String {
    let pair = Ed25519KeyPair::from_seed_unchecked(&[seed; 32]).unwrap();
    let key = [text(b"ssh-ed25519"), text(pair.public_key().as_ref())].concat();
    format!("ssh-ed25519 {}", STANDARD.encode(key))
}

impl Ssh {
    pub async fn start(data: Arc<Vec<u8>>, silent: Silent) -> Ssh {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let at = listener.local_addr().unwrap();
        let key = Arc::new(AtomicU8::new(3));
        let seed = key.clone();
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let data = data.clone();
                let seed = seed.load(Ordering::SeqCst);
                tokio::spawn(async move {
                    let mut line = Line::meet(stream, seed).await?;
                    line.sign_in().await?;
                    line.serve(&data, silent).await
                });
            }
        });
        Ssh { at, key }
    }

    pub fn url(&self, scheme: &str) -> String {
        format!("{scheme}://{}/file.bin", self.at)
    }
}

// The types of the protocols

fn text(data: &[u8]) -> Vec<u8> {
    let length = u32::try_from(data.len()).unwrap();
    [&length.to_be_bytes(), data].concat()
}

/// A positive number of any length.
fn number(data: &[u8]) -> Vec<u8> {
    let zeros = data.iter().take_while(|b| **b == 0).count();
    let data = &data[zeros..];
    if data.first().is_some_and(|b| *b >= 0x80) {
        text(&[&[0], data].concat())
    } else {
        text(data)
    }
}

/// Reads a message from the front.
struct Fields<'a>(&'a [u8]);

impl<'a> Fields<'a> {
    fn take(&mut self, n: usize) -> &'a [u8] {
        let (taken, rest) = self.0.split_at(n);
        self.0 = rest;
        taken
    }

    fn byte(&mut self) -> u8 {
        self.take(1)[0]
    }

    fn u32(&mut self) -> u32 {
        u32::from_be_bytes(self.take(4).try_into().unwrap())
    }

    fn u64(&mut self) -> u64 {
        u64::from_be_bytes(self.take(8).try_into().unwrap())
    }

    fn text(&mut self) -> &'a [u8] {
        let length = self.u32();
        self.take(length as usize)
    }
}

/// One connection.
struct Line {
    stream: BufReader<TcpStream>,
    keys: Option<(OpeningKey, SealingKey)>,
    received: u32,
    sent: u32,
}

impl Line {
    async fn send(&mut self, message: &[u8]) -> io::Result<()> {
        // The length is not counted for the padding once there are keys
        let counted = if self.keys.is_some() { 1 } else { 5 };
        let padding = 4 + (8 - (counted + message.len() + 4) % 8) % 8;
        let length = u32::try_from(1 + message.len() + padding).unwrap();
        let mut packet = length.to_be_bytes().to_vec();
        packet.push(u8::try_from(padding).unwrap());
        packet.extend(message);
        packet.extend(vec![0; padding]);
        if let Some((_, key)) = &self.keys {
            let mut tag = [0; TAG_LEN];
            key.seal_in_place(self.sent, &mut packet, &mut tag);
            packet.extend(tag);
        }
        self.sent = self.sent.wrapping_add(1);
        self.stream.write_all(&packet).await
    }

    async fn receive(&mut self) -> io::Result<Vec<u8>> {
        let mut head = [0; 4];
        self.stream.read_exact(&mut head).await?;
        let plain = match &self.keys {
            Some((key, _)) => key.decrypt_packet_length(self.received, head),
            None => head,
        };
        let mut packet = head.to_vec();
        packet.resize(4 + u32::from_be_bytes(plain) as usize, 0);
        self.stream.read_exact(&mut packet[4..]).await?;
        if let Some((key, _)) = &self.keys {
            let mut tag = [0; TAG_LEN];
            self.stream.read_exact(&mut tag).await?;
            key.open_in_place(self.received, &mut packet, &tag).unwrap();
        }
        self.received = self.received.wrapping_add(1);
        let padding = usize::from(packet[4]);
        match packet[5..packet.len() - padding].to_vec() {
            // It has enough: the key is not the one it knows, or it was told to end
            message if message.first() == Some(&1) => Err(io::ErrorKind::ConnectionAborted.into()),
            message => Ok(message),
        }
    }

    /// The first part of the protocol, up to the keys.
    async fn meet(stream: TcpStream, seed: u8) -> io::Result<Line> {
        const VERSION: &str = "SSH-2.0-test";
        let mut line = Line {
            stream: BufReader::new(stream),
            keys: None,
            received: 0,
            sent: 0,
        };
        let hello = format!("{VERSION}\r\n");
        line.stream.write_all(hello.as_bytes()).await?;
        let mut theirs = String::new();
        line.stream.read_line(&mut theirs).await?;

        let mut offer = [&[20], &[7; 16][..]].concat();
        for list in [
            "curve25519-sha256",
            "ssh-ed25519",
            "chacha20-poly1305@openssh.com",
            "chacha20-poly1305@openssh.com",
            "hmac-sha2-256",
            "hmac-sha2-256",
            "none",
            "none",
            "",
            "",
        ] {
            offer.extend(text(list.as_bytes()));
        }
        offer.extend([0; 5]);
        line.send(&offer).await?;
        let their_offer = line.receive().await?;
        let ask = line.receive().await?;
        let mut ask = Fields(&ask);
        assert_eq!(ask.byte(), 30);
        let their_key = ask.text();

        let host = Ed25519KeyPair::from_seed_unchecked(&[seed; 32]).unwrap();
        let host_key = [text(b"ssh-ed25519"), text(host.public_key().as_ref())].concat();
        let own = EphemeralPrivateKey::generate(&X25519, &SystemRandom::new()).unwrap();
        let own_key = own.compute_public_key().unwrap();
        let peer = UnparsedPublicKey::new(&X25519, their_key);
        let secret = agree_ephemeral(own, &peer, number).unwrap();
        let mut hash = Context::new(&SHA256);
        for part in [
            text(theirs.trim_end().as_bytes()),
            text(VERSION.as_bytes()),
            text(&their_offer),
            text(&offer),
            text(&host_key),
            text(their_key),
            text(own_key.as_ref()),
        ] {
            hash.update(&part);
        }
        hash.update(&secret);
        let hash = hash.finish();
        let signature = [
            text(b"ssh-ed25519"),
            text(host.sign(hash.as_ref()).as_ref()),
        ];
        let reply = [
            vec![31],
            text(&host_key),
            text(own_key.as_ref()),
            text(&signature.concat()),
        ];
        line.send(&reply.concat()).await?;
        line.send(&[21]).await?;
        assert_eq!(line.receive().await?, [21]);

        let key = |letter: &[u8]| -> [u8; 64] {
            let part = |last: &[&[u8]]| {
                let mut context = Context::new(&SHA256);
                context.update(&secret);
                context.update(hash.as_ref());
                last.iter().for_each(|l| context.update(l));
                context.finish()
            };
            let first = part(&[letter, hash.as_ref()]);
            let second = part(&[first.as_ref()]);
            let both = [first.as_ref(), second.as_ref()].concat();
            both.try_into().unwrap()
        };
        line.keys = Some((OpeningKey::new(&key(b"C")), SealingKey::new(&key(b"D"))));
        Ok(line)
    }

    /// Lets everybody in who has a password, and opens the channel.
    async fn sign_in(&mut self) -> io::Result<()> {
        loop {
            let message = self.receive().await?;
            let mut fields = Fields(&message);
            match fields.byte() {
                5 => {
                    let accept = [&[6], text(fields.text()).as_slice()].concat();
                    self.send(&accept).await?;
                }
                50 => {
                    let (_, _, method) = (fields.text(), fields.text(), fields.text());
                    let answer = if method == b"password" {
                        vec![52]
                    } else {
                        [vec![51], text(b"password"), vec![0]].concat()
                    };
                    self.send(&answer).await?;
                }
                90 => {
                    assert_eq!(fields.text(), b"session");
                    // The number of the channel is 0 on both sides
                    assert_eq!(fields.u32(), 0);
                    let mut answer = vec![91];
                    for n in [0_u32, 0, 1 << 30, 32 << 10] {
                        answer.extend(n.to_be_bytes());
                    }
                    return self.send(&answer).await;
                }
                other => panic!("message {other}"),
            }
        }
    }

    async fn data(&mut self, data: &[u8]) -> io::Result<()> {
        for part in data.chunks(16 << 10) {
            let message = [&[94, 0, 0, 0, 0], text(part).as_slice()].concat();
            self.send(&message).await?;
        }
        Ok(())
    }

    /// The next data of the client; `None` when it closes the channel.
    async fn next(&mut self) -> io::Result<Option<Vec<u8>>> {
        loop {
            let message = self.receive().await?;
            let mut fields = Fields(&message);
            match fields.byte() {
                94 => {
                    fields.u32();
                    return Ok(Some(fields.text().to_vec()));
                }
                97 => return Ok(None),
                _ => {}
            }
        }
    }

    async fn serve(&mut self, file: &[u8], silent: Silent) -> io::Result<()> {
        let command = loop {
            let message = self.receive().await?;
            let mut fields = Fields(&message);
            if fields.byte() != 98 {
                continue;
            }
            fields.u32();
            let kind = fields.text();
            let wants_reply = fields.byte() == 1;
            if wants_reply {
                self.send(&[99, 0, 0, 0, 0]).await?;
            }
            if kind == b"exec" || kind == b"subsystem" {
                break fields.text().to_vec();
            }
        };
        if command == b"sftp" {
            self.sftp(file, silent).await?;
        } else {
            self.scp(file, silent).await?;
        }
        if silent != Silent::Never {
            return self.say_nothing().await;
        }
        self.send(&[96, 0, 0, 0, 0]).await?;
        self.send(&[97, 0, 0, 0, 0]).await
    }

    async fn say_nothing(&mut self) -> io::Result<()> {
        while self.stream.read_u8().await.is_ok() {}
        Ok(())
    }

    async fn scp(&mut self, file: &[u8], silent: Silent) -> io::Result<()> {
        self.next().await?;
        self.data(b"T1700000000 0 1700000000 0\n").await?;
        self.next().await?;
        let head = format!("C0644 {} file.bin\n", file.len());
        self.data(head.as_bytes()).await?;
        self.next().await?;
        if let Silent::After(bytes) = silent {
            return self.data(&file[..bytes]).await;
        }
        self.data(file).await?;
        self.data(&[0]).await?;
        self.next().await?;
        Ok(())
    }

    async fn sftp(&mut self, file: &[u8], silent: Silent) -> io::Result<()> {
        let mut waiting = Vec::new();
        while let Some(data) = self.next().await? {
            waiting.extend(data);
            while waiting.len() >= 4 {
                let length = 4 + Fields(&waiting).u32() as usize;
                if waiting.len() < length {
                    break;
                }
                let request: Vec<u8> = waiting.drain(..length).skip(4).collect();
                let mut fields = Fields(&request);
                let kind = fields.byte();
                // The number of the request, or the version
                let id = fields.u32().to_be_bytes().to_vec();
                let status =
                    |code: u8| [vec![101], id.clone(), vec![0, 0, 0, code], vec![0; 8]].concat();
                let answer = match kind {
                    1 => vec![2, 0, 0, 0, 3],
                    3 => [vec![102], id, text(b"h")].concat(),
                    4 if silent == Silent::AtClose => return Ok(()),
                    4 => status(0),
                    5 => {
                        fields.text();
                        let from = usize::try_from(fields.u64()).unwrap().min(file.len());
                        let to = (from + fields.u32() as usize).min(file.len());
                        match silent {
                            Silent::After(bytes) if from >= bytes => return Ok(()),
                            _ if from == to => status(1),
                            _ => [vec![103], id, text(&file[from..to])].concat(),
                        }
                    }
                    // The size only
                    7 | 8 | 17 => {
                        let size = (file.len() as u64).to_be_bytes().to_vec();
                        [vec![105], id, vec![0, 0, 0, 1], size].concat()
                    }
                    16 => {
                        let name = [text(b"/"), text(b"/")].concat();
                        [vec![104], id, vec![0, 0, 0, 1], name, vec![0; 4]].concat()
                    }
                    other => panic!("request {other}"),
                };
                self.data(&text(&answer)).await?;
            }
        }
        Ok(())
    }
}
