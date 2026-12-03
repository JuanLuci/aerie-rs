//! SecureTransport (`SSLCreateContext` and friends), client side, over
//! rustls. .NET's SslStream drives it: it hands over read and write
//! callbacks that move bytes between its own buffers and the socket, asks
//! to stop once the server's certificates are in (break on server auth),
//! checks them itself through SecTrust ([`super::sec`]), and goes on.
//!
//! rustls checks the handshake's signatures; the certificate chain is left
//! to the caller exactly as on macOS. A context made by anything that does
//! not ask to break on server auth gets the chain checked here, against the
//! system's roots and the peer name.

use std::ffi::{c_char, c_int};
use std::io::{self, Read, Write};
use std::sync::{Arc, Mutex};

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{ClientConfig, ClientConnection, DigitallySignedStruct, SignatureScheme};

use super::cf;
use super::sec::{self, Item, NO_ERR};

const ERR_SEC_PARAM: c_int = -50;
const ERR_SSL_WOULD_BLOCK: c_int = -9803;
const ERR_SSL_CLOSED_GRACEFUL: c_int = -9805;
const ERR_SSL_CLOSED_ABORT: c_int = -9806;
const ERR_SSL_X_CERT_CHAIN_INVALID: c_int = -9807;
const ERR_SSL_PROTOCOL: c_int = -9800;
const ERR_SSL_CLOSED_NO_NOTIFY: c_int = -9816;
const ERR_SSL_SERVER_AUTH_COMPLETED: c_int = -9841;
const ERR_SSL_PEER_HANDSHAKE_FAIL: c_int = -9824;

// SSLProtocol.
const TLS12: c_int = 8;
const TLS13: c_int = 10;

type IoFunc = extern "C" fn(conn: u64, data: *mut u8, len: *mut usize) -> c_int;

pub(crate) struct Ssl {
    connection: u64,
    read: Option<IoFunc>,
    write: Option<IoFunc>,
    peer: String,
    alpn: Vec<Vec<u8>>,
    min: c_int,
    max: c_int,
    break_on_server_auth: bool,
    chain: Arc<Mutex<Option<Vec<Vec<u8>>>>>,
    reported_server_auth: bool,
    tls: Option<ClientConnection>,
    closed: bool,
    failed: bool,
}

/// Captures the server's certificates and checks the handshake signatures.
#[derive(Debug)]
struct Capture {
    chain: Arc<Mutex<Option<Vec<Vec<u8>>>>>,
    algs: rustls::crypto::WebPkiSupportedAlgorithms,
}

impl ServerCertVerifier for Capture {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        _name: &ServerName<'_>,
        _ocsp: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        let mut all = vec![end_entity.as_ref().to_vec()];
        all.extend(intermediates.iter().map(|c| c.as_ref().to_vec()));
        *self.chain.lock().unwrap() = Some(all);
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(message, cert, dss, &self.algs)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(message, cert, dss, &self.algs)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.algs.supported_schemes()
    }
}

/// The caller's socket, through its callbacks.
struct Io<'a> {
    conn: u64,
    read: IoFunc,
    write: IoFunc,
    status: &'a mut c_int,
}

impl Read for Io<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let mut n = buf.len();
        let st = (self.read)(self.conn, buf.as_mut_ptr(), &mut n);
        if n > 0 {
            return Ok(n);
        }
        *self.status = st;
        match st {
            ERR_SSL_WOULD_BLOCK => Err(io::ErrorKind::WouldBlock.into()),
            // Closed, gracefully or not: the end of the stream.
            _ => Ok(0),
        }
    }
}

impl Write for Io<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let mut n = buf.len();
        let st = (self.write)(self.conn, buf.as_ptr() as *mut u8, &mut n);
        if st != NO_ERR && st != ERR_SSL_WOULD_BLOCK {
            *self.status = st;
            return Err(io::Error::other("write failed"));
        }
        if n == 0 {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn provider() -> Arc<rustls::crypto::CryptoProvider> {
    static P: std::sync::OnceLock<Arc<rustls::crypto::CryptoProvider>> = std::sync::OnceLock::new();
    P.get_or_init(|| Arc::new(rustls::crypto::ring::default_provider()))
        .clone()
}

impl Ssl {
    fn start(&mut self) -> Result<(), c_int> {
        if self.tls.is_some() {
            return Ok(());
        }
        let p = provider();
        let mut versions: Vec<&'static rustls::SupportedProtocolVersion> = Vec::new();
        if self.max == 0 || self.max >= TLS13 {
            versions.push(&rustls::version::TLS13);
        }
        if self.min == 0 || self.min <= TLS12 {
            versions.push(&rustls::version::TLS12);
        }
        let verifier = Arc::new(Capture {
            chain: self.chain.clone(),
            algs: p.signature_verification_algorithms,
        });
        let mut cfg = ClientConfig::builder_with_provider(p)
            .with_protocol_versions(&versions)
            .map_err(|_| ERR_SEC_PARAM)?
            .dangerous()
            .with_custom_certificate_verifier(verifier)
            .with_no_client_auth();
        cfg.alpn_protocols = self.alpn.clone();
        let name = ServerName::try_from(self.peer.clone())
            .unwrap_or_else(|_| ServerName::try_from("localhost").unwrap());
        let conn = ClientConnection::new(Arc::new(cfg), name).map_err(|_| ERR_SEC_PARAM)?;
        self.tls = Some(conn);
        Ok(())
    }

    fn io_parts(&mut self) -> Result<(u64, IoFunc, IoFunc), c_int> {
        match (self.read, self.write) {
            (Some(r), Some(w)) => Ok((self.connection, r, w)),
            _ => Err(ERR_SEC_PARAM),
        }
    }

    /// Writes out everything rustls has to send.
    fn flush(&mut self) -> Result<(), c_int> {
        let (conn, read, write) = self.io_parts()?;
        let tls = self.tls.as_mut().ok_or(ERR_SEC_PARAM)?;
        let mut status = NO_ERR;
        while tls.wants_write() {
            let mut io = Io {
                conn,
                read,
                write,
                status: &mut status,
            };
            match tls.write_tls(&mut io) {
                Ok(_) => {}
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Err(ERR_SSL_WOULD_BLOCK),
                Err(_) => return Err(status),
            }
        }
        Ok(())
    }

    /// Reads what the peer sent and processes it. `Ok(false)`: nothing more.
    fn receive(&mut self) -> Result<bool, c_int> {
        let (conn, read, write) = self.io_parts()?;
        let tls = self.tls.as_mut().ok_or(ERR_SEC_PARAM)?;
        let mut status = NO_ERR;
        let mut io = Io {
            conn,
            read,
            write,
            status: &mut status,
        };
        match tls.read_tls(&mut io) {
            Ok(0) => {
                self.closed = true;
                return Ok(false);
            }
            Ok(_) => {}
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Err(ERR_SSL_WOULD_BLOCK),
            Err(_) => return Err(ERR_SSL_PROTOCOL),
        }
        if let Err(e) = tls.process_new_packets() {
            if std::env::var_os("AERIE_TRACE").is_some() {
                eprintln!("  TLS with {}: {e}", self.peer);
            }
            self.failed = true;
            // Send the alert rustls queued, if it can be.
            let _ = self.flush();
            return Err(match e {
                rustls::Error::AlertReceived(_) => ERR_SSL_PEER_HANDSHAKE_FAIL,
                _ => ERR_SSL_PROTOCOL,
            });
        }
        Ok(true)
    }

    fn handshake(&mut self) -> c_int {
        if let Err(e) = self.start() {
            return e;
        }
        loop {
            if self.break_on_server_auth
                && !self.reported_server_auth
                && self.chain.lock().unwrap().is_some()
            {
                self.reported_server_auth = true;
                return ERR_SSL_SERVER_AUTH_COMPLETED;
            }
            if !self.break_on_server_auth && !self.reported_server_auth {
                if let Some(chain) = self.chain.lock().unwrap().clone() {
                    self.reported_server_auth = true;
                    if !self.chain_trusted(&chain) {
                        self.failed = true;
                        return ERR_SSL_X_CERT_CHAIN_INVALID;
                    }
                }
            }
            if let Err(e) = self.flush() {
                return e;
            }
            if !self.tls.as_ref().unwrap().is_handshaking() {
                return NO_ERR;
            }
            match self.receive() {
                Ok(true) => {}
                Ok(false) => return ERR_SSL_CLOSED_ABORT,
                Err(e) => return e,
            }
        }
    }

    fn chain_trusted(&self, chain: &[Vec<u8>]) -> bool {
        if sec::verify_chain(chain, sec::system_roots()).is_err() {
            return false;
        }
        let Ok(name) = ServerName::try_from(self.peer.as_str()) else {
            return false;
        };
        let leaf = CertificateDer::from(chain[0].as_slice());
        webpki::EndEntityCert::try_from(&leaf)
            .is_ok_and(|ee| ee.verify_is_valid_for_subject_name(&name).is_ok())
    }

    fn read_plain(&mut self, buf: &mut [u8]) -> (c_int, usize) {
        if self.tls.is_none() {
            return (ERR_SEC_PARAM, 0);
        }
        loop {
            match self.tls.as_mut().unwrap().reader().read(buf) {
                Ok(0) if !buf.is_empty() => return (ERR_SSL_CLOSED_GRACEFUL, 0),
                Ok(n) => return (NO_ERR, n),
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
                Err(_) => return (ERR_SSL_CLOSED_NO_NOTIFY, 0),
            }
            if self.closed {
                return (ERR_SSL_CLOSED_NO_NOTIFY, 0);
            }
            match self.receive() {
                Ok(_) => {
                    // Key updates and tickets may want answers.
                    if let Err(e) = self.flush() {
                        if e != ERR_SSL_WOULD_BLOCK {
                            return (e, 0);
                        }
                    }
                }
                Err(e) => return (e, 0),
            }
        }
    }

    fn write_plain(&mut self, data: &[u8]) -> (c_int, usize) {
        let Some(tls) = self.tls.as_mut() else {
            return (ERR_SEC_PARAM, 0);
        };
        if tls.writer().write_all(data).is_err() {
            return (ERR_SSL_CLOSED_ABORT, 0);
        }
        match self.flush() {
            Ok(()) => (NO_ERR, data.len()),
            Err(ERR_SSL_WOULD_BLOCK) => (NO_ERR, data.len()),
            Err(e) => (e, 0),
        }
    }
}

fn ssl(ctx: u64) -> Option<&'static Mutex<Ssl>> {
    match sec::item(ctx) {
        Some(Item::Ssl(s)) => Some(s),
        _ => None,
    }
}

macro_rules! with_ssl {
    ($ctx:expr, |$s:ident| $body:expr) => {
        match ssl($ctx) {
            Some(m) => {
                let mut guard = m.lock().unwrap();
                let $s: &mut Ssl = &mut guard;
                $body
            }
            None => ERR_SEC_PARAM,
        }
    };
}

extern "C" fn ssl_create_context(_alloc: u64, side: c_int, _ty: c_int) -> u64 {
    // kSSLServerSide 0, kSSLClientSide 1.
    if side != 1 {
        eprintln!("aerie-loader: a TLS server context was asked for; only clients are supported");
        return 0;
    }
    sec::make(Item::Ssl(Mutex::new(Ssl {
        connection: 0,
        read: None,
        write: None,
        peer: String::new(),
        alpn: Vec::new(),
        min: 0,
        max: 0,
        break_on_server_auth: false,
        chain: Arc::new(Mutex::new(None)),
        reported_server_auth: false,
        tls: None,
        closed: false,
        failed: false,
    })))
}

extern "C" fn ssl_set_connection(ctx: u64, conn: u64) -> c_int {
    with_ssl!(ctx, |s| {
        s.connection = conn;
        NO_ERR
    })
}

extern "C" fn ssl_set_io_funcs(ctx: u64, read: IoFunc, write: IoFunc) -> c_int {
    with_ssl!(ctx, |s| {
        s.read = Some(read);
        s.write = Some(write);
        NO_ERR
    })
}

extern "C" fn ssl_set_peer_domain_name(ctx: u64, name: *const c_char, len: usize) -> c_int {
    let b = unsafe { std::slice::from_raw_parts(name as *const u8, len) };
    let n = String::from_utf8_lossy(b).trim_end_matches('\0').to_owned();
    with_ssl!(ctx, |s| {
        s.peer = n;
        NO_ERR
    })
}

extern "C" fn ssl_get_peer_domain_name_length(ctx: u64, len: *mut usize) -> c_int {
    with_ssl!(ctx, |s| {
        unsafe { *len = s.peer.len() };
        NO_ERR
    })
}

extern "C" fn ssl_set_protocol_version_min(ctx: u64, v: c_int) -> c_int {
    with_ssl!(ctx, |s| {
        s.min = v;
        NO_ERR
    })
}

extern "C" fn ssl_set_protocol_version_max(ctx: u64, v: c_int) -> c_int {
    with_ssl!(ctx, |s| {
        s.max = v;
        NO_ERR
    })
}

extern "C" fn ssl_ok() -> c_int {
    NO_ERR
}

extern "C" fn ssl_set_session_option(ctx: u64, option: c_int, value: bool) -> c_int {
    with_ssl!(ctx, |s| {
        // kSSLSessionOptionBreakOnServerAuth.
        if option == 0 {
            s.break_on_server_auth = value;
        }
        NO_ERR
    })
}

extern "C" fn ssl_set_alpn_protocols(ctx: u64, protocols: u64) -> c_int {
    let n = cf::array_get_count(protocols);
    let list: Vec<Vec<u8>> = (0..n)
        .filter_map(|i| cf::text(cf::array_get_value_at_index(protocols, i)))
        .map(String::into_bytes)
        .collect();
    with_ssl!(ctx, |s| {
        s.alpn = list;
        NO_ERR
    })
}

extern "C" fn ssl_copy_alpn_protocols(ctx: u64, out: *mut u64) -> c_int {
    with_ssl!(ctx, |s| {
        let chosen: Vec<u64> = s
            .tls
            .as_ref()
            .and_then(|t| t.alpn_protocol())
            .map(|p| super::objc::string(&String::from_utf8_lossy(p)))
            .into_iter()
            .collect();
        unsafe { *out = cf::array_create(0, chosen.as_ptr(), chosen.len() as isize, 0) };
        NO_ERR
    })
}

extern "C" fn ssl_handshake(ctx: u64) -> c_int {
    with_ssl!(ctx, |s| s.handshake())
}

extern "C" fn ssl_read(ctx: u64, buf: *mut u8, len: usize, done: *mut usize) -> c_int {
    let b = unsafe { std::slice::from_raw_parts_mut(buf, len) };
    with_ssl!(ctx, |s| {
        let (st, n) = s.read_plain(b);
        unsafe { *done = n };
        st
    })
}

extern "C" fn ssl_write(ctx: u64, buf: *const u8, len: usize, done: *mut usize) -> c_int {
    let b = unsafe { std::slice::from_raw_parts(buf, len) };
    with_ssl!(ctx, |s| {
        let (st, n) = s.write_plain(b);
        unsafe { *done = n };
        st
    })
}

extern "C" fn ssl_close(ctx: u64) -> c_int {
    with_ssl!(ctx, |s| {
        if let Some(t) = s.tls.as_mut() {
            t.send_close_notify();
            let _ = s.flush();
        }
        s.closed = true;
        NO_ERR
    })
}

extern "C" fn ssl_get_session_state(ctx: u64, out: *mut c_int) -> c_int {
    with_ssl!(ctx, |s| {
        // kSSLIdle, kSSLHandshake, kSSLConnected, kSSLClosed, kSSLAborted.
        let state = match &s.tls {
            _ if s.failed => 4,
            _ if s.closed => 3,
            None => 0,
            Some(t) if t.is_handshaking() => 1,
            Some(_) => 2,
        };
        unsafe { *out = state };
        NO_ERR
    })
}

extern "C" fn ssl_get_negotiated_protocol_version(ctx: u64, out: *mut c_int) -> c_int {
    with_ssl!(ctx, |s| {
        let v = match s.tls.as_ref().and_then(|t| t.protocol_version()) {
            Some(rustls::ProtocolVersion::TLSv1_3) => TLS13,
            Some(rustls::ProtocolVersion::TLSv1_2) => TLS12,
            _ => 0,
        };
        unsafe { *out = v };
        NO_ERR
    })
}

extern "C" fn ssl_get_negotiated_cipher(ctx: u64, out: *mut u16) -> c_int {
    with_ssl!(ctx, |s| {
        let v = s
            .tls
            .as_ref()
            .and_then(|t| t.negotiated_cipher_suite())
            .map_or(0, |c| u16::from(c.suite()));
        unsafe { *out = v };
        NO_ERR
    })
}

extern "C" fn ssl_copy_peer_trust(ctx: u64, out: *mut u64) -> c_int {
    with_ssl!(ctx, |s| {
        let Some(chain) = s.chain.lock().unwrap().clone() else {
            unsafe { *out = 0 };
            return ERR_SEC_PARAM;
        };
        let certs = chain.into_iter().map(sec::new_cert).collect();
        unsafe { *out = sec::new_trust(certs) };
        NO_ERR
    })
}

extern "C" fn ssl_copy_distinguished_names(_ctx: u64, out: *mut u64) -> c_int {
    unsafe { *out = 0 };
    NO_ERR
}

extern "C" fn ssl_set_certificate(_ctx: u64, _certs: u64) -> c_int {
    eprintln!("aerie-loader: TLS client certificates are not supported yet");
    NO_ERR
}

pub fn resolve(name: &str) -> Option<u64> {
    match super::host_name(name) {
        "SSLCreateContext" => crate::addr!(ssl_create_context),
        "SSLSetConnection" => crate::addr!(ssl_set_connection),
        "SSLSetIOFuncs" => crate::addr!(ssl_set_io_funcs),
        "SSLSetPeerDomainName" => crate::addr!(ssl_set_peer_domain_name),
        "SSLGetPeerDomainNameLength" => crate::addr!(ssl_get_peer_domain_name_length),
        "SSLSetProtocolVersionMin" => crate::addr!(ssl_set_protocol_version_min),
        "SSLSetProtocolVersionMax" => crate::addr!(ssl_set_protocol_version_max),
        "SSLSetEnabledCiphers"
        | "SSLSetClientSideAuthenticate"
        | "SSLSetCertificateAuthorities" => crate::addr!(ssl_ok),
        "SSLSetSessionOption" => crate::addr!(ssl_set_session_option),
        "SSLSetALPNProtocols" => crate::addr!(ssl_set_alpn_protocols),
        "SSLCopyALPNProtocols" => crate::addr!(ssl_copy_alpn_protocols),
        "SSLHandshake" => crate::addr!(ssl_handshake),
        "SSLRead" => crate::addr!(ssl_read),
        "SSLWrite" => crate::addr!(ssl_write),
        "SSLClose" => crate::addr!(ssl_close),
        "SSLGetSessionState" => crate::addr!(ssl_get_session_state),
        "SSLGetNegotiatedProtocolVersion" => crate::addr!(ssl_get_negotiated_protocol_version),
        "SSLGetNegotiatedCipher" => crate::addr!(ssl_get_negotiated_cipher),
        "SSLCopyPeerTrust" => crate::addr!(ssl_copy_peer_trust),
        "SSLCopyDistinguishedNames" => crate::addr!(ssl_copy_distinguished_names),
        "SSLSetCertificate" => crate::addr!(ssl_set_certificate),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{TcpListener, TcpStream};
    use std::os::fd::AsRawFd;

    extern "C" fn sock_read(conn: u64, data: *mut u8, len: *mut usize) -> c_int {
        let want = unsafe { *len };
        let n = unsafe { libc::read(conn as c_int, data as *mut libc::c_void, want) };
        unsafe { *len = n.max(0) as usize };
        match n {
            0 => ERR_SSL_CLOSED_GRACEFUL,
            n if (n as usize) < want => ERR_SSL_WOULD_BLOCK,
            _ => NO_ERR,
        }
    }

    extern "C" fn sock_write(conn: u64, data: *mut u8, len: *mut usize) -> c_int {
        let n = unsafe { libc::write(conn as c_int, data as *const libc::c_void, *len) };
        unsafe { *len = n.max(0) as usize };
        NO_ERR
    }

    fn s_chain(ctx: u64) -> Vec<Vec<u8>> {
        ssl(ctx)
            .unwrap()
            .lock()
            .unwrap()
            .chain
            .lock()
            .unwrap()
            .clone()
            .unwrap()
    }

    #[test]
    fn handshake_breaks_for_trust_then_carries_data() {
        let key = rcgen::KeyPair::generate().unwrap();
        let cert = rcgen::CertificateParams::new(vec!["aerie.test".into()])
            .unwrap()
            .self_signed(&key)
            .unwrap();
        let der = cert.der().to_vec();
        let server_cfg = rustls::ServerConfig::builder_with_provider(provider())
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(
                vec![CertificateDer::from(der.clone())],
                rustls::pki_types::PrivateKeyDer::Pkcs8(key.serialize_der().into()),
            )
            .unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let (sock, _) = listener.accept().unwrap();
            let conn = rustls::ServerConnection::new(Arc::new(server_cfg)).unwrap();
            let mut s = rustls::StreamOwned::new(conn, sock);
            let mut b = [0u8; 4];
            s.read_exact(&mut b).unwrap();
            s.write_all(&b).unwrap();
            s.flush().unwrap();
        });
        let sock = TcpStream::connect(("127.0.0.1", port)).unwrap();
        let ctx = ssl_create_context(0, 1, 0);
        assert_eq!(ssl_set_connection(ctx, sock.as_raw_fd() as u64), NO_ERR);
        ssl_set_io_funcs(ctx, sock_read, sock_write);
        let name = b"aerie.test";
        ssl_set_peer_domain_name(ctx, name.as_ptr() as *const c_char, name.len());
        ssl_set_session_option(ctx, 0, true);
        let mut st = ssl_handshake(ctx);
        while st == ERR_SSL_WOULD_BLOCK {
            st = ssl_handshake(ctx);
        }
        assert_eq!(st, ERR_SSL_SERVER_AUTH_COMPLETED);
        let mut trust = 0;
        assert_eq!(ssl_copy_peer_trust(ctx, &mut trust), NO_ERR);
        // The server's certificate is what the trust holds.
        let chain = s_chain(ctx);
        assert_eq!(chain, vec![der.clone()]);
        assert_ne!(trust, 0);
        loop {
            st = ssl_handshake(ctx);
            if st != ERR_SSL_WOULD_BLOCK {
                break;
            }
        }
        assert_eq!(st, NO_ERR);
        let mut done = 0;
        assert_eq!(ssl_write(ctx, b"ping".as_ptr(), 4, &mut done), NO_ERR);
        assert_eq!(done, 4);
        let mut back = [0u8; 4];
        let mut got = 0;
        while got < 4 {
            let st = ssl_read(ctx, back[got..].as_mut_ptr(), 4 - got, &mut done);
            assert!(st == NO_ERR || st == ERR_SSL_WOULD_BLOCK, "read: {st}");
            got += done;
        }
        assert_eq!(&back, b"ping");
        let mut v = 0;
        ssl_get_negotiated_protocol_version(ctx, &mut v);
        assert_eq!(v, TLS13);
        server.join().unwrap();
    }
}
