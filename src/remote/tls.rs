use crate::remote::server::detect_lan_ip;
use anyhow::{bail, Context, Result};
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use rustls::ServerConfig;
use std::fs::{self, File};
use std::io::BufReader;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use tracing::info;

pub fn tls_dir() -> PathBuf {
    if let Ok(xdg) = std::env::var("XDG_CONFIG_HOME") {
        if !xdg.is_empty() {
            return PathBuf::from(xdg).join("uzimouse").join("tls");
        }
    }
    let home = std::env::var("HOME").unwrap_or_else(|_| ".".to_string());
    PathBuf::from(home)
        .join(".config")
        .join("uzimouse")
        .join("tls")
}

/// Ensures a local ECDSA P-256 self-signed TLS certificate exists and loads it into `rustls::ServerConfig`.
pub fn load_or_generate_tls_config() -> Result<Arc<ServerConfig>> {
    let dir = tls_dir();
    let cert_path = dir.join("cert.pem");
    let key_path = dir.join("key.pem");

    if !cert_path.exists() || !key_path.exists() {
        generate_self_signed(&dir, &cert_path, &key_path)?;
    }

    let certs = load_certs(&cert_path)?;
    let key = load_private_key(&key_path)?;

    let cfg = ServerConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .with_safe_default_protocol_versions()
        .context("Failed to select TLS protocol versions")?
        .with_no_client_auth()
        .with_single_cert(certs, key)
        .context("Failed to initialize rustls ServerConfig")?;

    Ok(Arc::new(cfg))
}

fn generate_self_signed(dir: &Path, cert_path: &Path, key_path: &Path) -> Result<()> {
    fs::create_dir_all(dir)
        .with_context(|| format!("Failed to create TLS directory {}", dir.display()))?;

    let lan_ip = detect_lan_ip().unwrap_or_else(|| "127.0.0.1".to_string());
    let hostname = fs::read_to_string("/etc/hostname")
        .map(|s| s.trim().to_string())
        .unwrap_or_else(|_| "localhost".to_string());

    let mut sans = vec![
        "IP:127.0.0.1".to_string(),
        "DNS:localhost".to_string(),
    ];
    if lan_ip != "127.0.0.1" {
        sans.push(format!("IP:{lan_ip}"));
    }
    if !hostname.is_empty() && hostname != "localhost" {
        sans.push(format!("DNS:{hostname}"));
        sans.push(format!("DNS:{hostname}.local"));
    }
    let san_ext = format!("subjectAltName={}", sans.join(","));

    info!(
        "Generating local ECDSA P-256 TLS certificate in {} (SANs: {})",
        dir.display(),
        sans.join(", ")
    );

    let status = Command::new("openssl")
        .args([
            "req",
            "-x509",
            "-newkey",
            "ec",
            "-pkeyopt",
            "ec_paramgen_curve:prime256v1",
            "-nodes",
            "-days",
            "3650",
            "-subj",
            "/CN=UziMouse LAN Remote",
            "-addext",
            &san_ext,
            "-keyout",
        ])
        .arg(key_path)
        .arg("-out")
        .arg(cert_path)
        .status()
        .context("Failed to execute `openssl` to generate local TLS certificate")?;

    if !status.success() {
        bail!("`openssl req` failed with status {status}");
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(key_path, fs::Permissions::from_mode(0o600));
    }

    Ok(())
}

fn load_certs(path: &Path) -> Result<Vec<CertificateDer<'static>>> {
    let f = File::open(path).with_context(|| format!("Failed to open {}", path.display()))?;
    let mut reader = BufReader::new(f);
    let certs: Vec<_> = rustls_pemfile::certs(&mut reader)
        .collect::<std::io::Result<Vec<_>>>()
        .with_context(|| format!("Failed to parse PEM certs in {}", path.display()))?;
    if certs.is_empty() {
        bail!("No certificates found in {}", path.display());
    }
    Ok(certs)
}

fn load_private_key(path: &Path) -> Result<PrivateKeyDer<'static>> {
    let f = File::open(path).with_context(|| format!("Failed to open {}", path.display()))?;
    let mut reader = BufReader::new(f);
    rustls_pemfile::private_key(&mut reader)
        .with_context(|| format!("Failed to parse private key in {}", path.display()))?
        .ok_or_else(|| anyhow::anyhow!("No private key found in {}", path.display()))
}
