//! Only this module builds clients. Session owns redirects, cancellation and pools.
use super::{
    Tls, TlsVersion, TransportConfig,
    capabilities::{
        ALPN_PROTOCOLS, ALPS_PROTOCOLS, ECH_POLICIES, EXTENSIONS, GROUPS, PROXY_SCHEMES,
        TLS13_CIPHERS,
    },
};
use anyhow::{Context, Result, ensure};
use std::{num::NonZeroU32, time::Duration};
use wreq::tls::{AlpsProtocol, TlsOptions, trust::CertStore};

impl From<TlsVersion> for wreq::tls::TlsVersion {
    fn from(version: TlsVersion) -> Self {
        match version {
            TlsVersion::V12 => Self::TLS_1_2,
            TlsVersion::V13 => Self::TLS_1_3,
        }
    }
}

// The backend's PEM stack reader tolerates unrelated text and empty stacks.
// A configured trust bundle must consist entirely of complete certificates.
pub(super) fn trust_roots(pem: &str) -> Result<CertStore> {
    const BEGIN: &str = "-----BEGIN CERTIFICATE-----";
    const END: &str = "-----END CERTIFICATE-----";
    let pem = pem.trim();
    ensure!(!pem.is_empty(), "empty transport.tls.ca_pem");
    let mut store = CertStore::builder();
    for block in pem.split_inclusive(END) {
        let block = block.trim_start();
        let content = block.strip_prefix(BEGIN).and_then(|s| s.strip_suffix(END));
        ensure!(
            content.is_some_and(|s| !s.contains("-----")),
            "invalid transport.tls.ca_pem"
        );
        store = store.add_pem_cert(block.as_bytes());
    }
    store.build().context("invalid transport.tls.ca_pem")
}

pub(super) fn proxy(address: &str) -> Result<wreq::Proxy> {
    // Do not let a lossy URL conversion turn an unsupported route into a direct connection.
    const ERROR: &str = "transport.proxy must be an HTTP(S) origin without credentials";
    let url = url::Url::parse(address).context(ERROR)?;
    let authority = address.split_once("://").context(ERROR)?.1;
    let authority = authority.strip_suffix('/').unwrap_or(authority);
    ensure!(
        PROXY_SCHEMES.contains(&url.scheme())
            && url.has_host()
            && url.port().is_some_and(|port| port != 0)
            && url.username().is_empty()
            && url.password().is_none()
            && !authority.is_empty()
            && !authority.ends_with(':')
            && !authority.contains(['@', '/', '\\', '?', '#'])
            && !address.contains(char::is_whitespace)
            && !address.contains(char::is_control),
        ERROR
    );
    wreq::Proxy::all(url.as_str()).context(ERROR)
}

fn convert<T: Copy>(values: &[String], entries: &[(&str, T)]) -> Result<Vec<T>> {
    values
        .iter()
        .map(|value| {
            entries
                .iter()
                .find(|(name, _)| *name == value)
                .map(|entry| entry.1)
                .with_context(|| format!("missing validated TLS mapping: {value}"))
        })
        .collect()
}

fn trust_anchor_ids(values: &[String]) -> Result<Vec<u8>> {
    let mut output = Vec::new();
    for value in values {
        output.push((value.len() / 2) as u8);
        for i in (0..value.len()).step_by(2) {
            output.push(u8::from_str_radix(&value[i..i + 2], 16)?);
        }
    }
    Ok(output)
}

fn tls_options(tls: &Tls) -> Result<TlsOptions> {
    let mut options = TlsOptions::builder()
        .min_tls_version(tls.min_version.map(wreq::tls::TlsVersion::from))
        .max_tls_version(tls.max_version.map(wreq::tls::TlsVersion::from))
        .record_size_limit(tls.record_size_limit)
        .server_padding(tls.server_padding)
        .permute_extensions(tls.permute_extensions)
        .grease_sigalgs_enabled(tls.grease_sigalgs)
        .grease_enabled(tls.grease);
    if let Some(protocols) = &tls.alpn_protocols {
        options = options.alpn_protocols(convert(protocols, ALPN_PROTOCOLS)?);
    }
    if !tls.alps_protocols.is_empty() {
        options = options.alps_protocols(convert(&tls.alps_protocols, ALPS_PROTOCOLS)?);
    }
    if let Some(enabled) = tls.alps_use_new_codepoint {
        options = options.alps_use_new_codepoint(enabled);
    }
    if let Some(enabled) = tls.session_ticket {
        options = options.session_ticket(enabled);
    }
    if let Some(policy) = &tls.ech_grease {
        let (_, value) = ECH_POLICIES
            .iter()
            .find(|(name, _)| *name == policy)
            .context("missing validated ECH GREASE policy")?;
        options = options.ech_grease(*value);
    }
    if let Some(enabled) = tls.ocsp_stapling {
        options = options.enable_ocsp_stapling(enabled);
    }
    if let Some(enabled) = tls.signed_cert_timestamps {
        options = options.enable_signed_cert_timestamps(enabled);
    }
    if let Some(enabled) = tls.pre_shared_key {
        options = options.pre_shared_key(enabled);
    }
    if let Some(enabled) = tls.psk_dhe_ke {
        options = options.psk_dhe_ke(enabled);
    }
    if let Some(skip) = tls.psk_skip_session_ticket {
        options = options.psk_skip_session_ticket(skip);
    }
    if let Some(enabled) = tls.renegotiation {
        options = options.renegotiation(enabled);
    }
    if !tls.delegated_credentials.is_empty() {
        options = options.delegated_credentials(tls.delegated_credentials.join(":"));
    }
    if let Some(anchors) = &tls.trust_anchors {
        options = options.trust_anchors(trust_anchor_ids(anchors)?);
    }
    let ciphers = &tls.cipher_suites;
    if !ciphers.tls12.is_empty() {
        options = options.cipher_list(ciphers.tls12.join(":"));
    }
    if !ciphers.tls13.is_empty() {
        options = options.tls13_cipher_list(convert(&ciphers.tls13, TLS13_CIPHERS)?);
    }
    if !tls.curves.is_empty() {
        options = options.curves_list(tls.curves.join(":"));
    }
    if !tls.sigalgs.is_empty() {
        options = options.sigalgs_list(tls.sigalgs.join(":"));
    }
    if !tls.key_shares.is_empty() {
        options = options.key_shares(convert(&tls.key_shares, GROUPS)?);
    }
    if !tls.extension_order.is_empty() {
        options = options.extension_permutation(convert(&tls.extension_order, EXTENSIONS)?);
    }
    if !tls.certificate_compression.is_empty() {
        options = options.certificate_compressors(super::certificate::BROTLI);
    }
    Ok(options.build())
}

impl TransportConfig {
    fn client_builder(&self, options: TlsOptions) -> wreq::ClientBuilder {
        let settings = &self.0.effective;
        let mut client = wreq::Client::builder()
            .redirect(wreq::redirect::Policy::none())
            .no_proxy()
            .tls_options(options);
        if let Some(roots) = &settings.tls.roots {
            client = client.tls_cert_store(roots.clone());
        }
        if let Some(proxy) = &settings.route {
            client = client.proxy(proxy.clone());
        }
        if let Some(ms) = settings.connect_timeout_ms {
            client = client.connect_timeout(duration(ms));
        }
        client
    }

    pub(crate) fn client(&self) -> Result<wreq::Client> {
        let settings = &self.0.effective;
        let mut client = self.client_builder(tls_options(&settings.tls)?);
        if let Some(ms) = settings.read_timeout_ms {
            client = client.read_timeout(duration(ms));
        }
        Ok(client.build()?)
    }

    /// Server-Sent Events keep idle streams open indefinitely, so omit the
    /// normal response-body read timeout while preserving TLS/proxy settings.
    pub(crate) fn sse_client(&self) -> Result<wreq::Client> {
        Ok(self
            .client_builder(tls_options(&self.0.effective.tls)?)
            .build()?)
    }

    pub(crate) fn supports_wss(&self) -> bool {
        self.0
            .effective
            .tls
            .alpn_protocols
            .as_deref()
            .is_none_or(|names| names.is_empty() || names.iter().any(|name| name == "http/1.1"))
    }

    /// RFC 6455 uses Upgrade, never HTTP/2 extended CONNECT. Keep the HTTP
    /// pool's options untouched and omit its response-body read timeout.
    pub(crate) fn ws_client(&self) -> Result<wreq::Client> {
        let mut options = tls_options(&self.0.effective.tls)?;
        let no_alpn = matches!(options.alpn_protocols.as_deref(), Some([]));
        if let Some(protocols) = options.alps_protocols.as_mut() {
            protocols.to_mut().retain(|p| *p == AlpsProtocol::HTTP1);
            if protocols.is_empty() {
                options.alps_protocols = None;
                options.alps_use_new_codepoint = false;
            }
        }
        let mut client = self.client_builder(options);
        // wreq's http1_only() and RequestBuilder::version() both force an
        // ALPN offer. With an empty list the backend falls back to HTTP/1.1.
        if !no_alpn {
            client = client.http1_only();
        }
        Ok(client.build()?)
    }
}

fn duration(ms: NonZeroU32) -> Duration {
    Duration::from_millis(ms.get().into())
}
