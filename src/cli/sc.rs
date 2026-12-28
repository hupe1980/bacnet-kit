//! Secure Connect commands.
use super::args::CredentialFiles;
use crate::{Failure, Outcome, cli::output::Output};
use bacnet_kit::sc_pki::{MAX_PEM_BYTES, check};
use serde_json::json;
use std::{fs::OpenOptions, io::Read, path::Path, time::SystemTime};
use x509_parser::time::ASN1Time;
use zeroize::Zeroizing;

/// Read a credential file. Messages name its role, never its path or content.
fn read(path: &Path, role: &'static str) -> Outcome<Zeroizing<Vec<u8>>> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK);
    }
    let mut file = options
        .open(path)
        .map_err(|_| format!("cannot open {role}"))?;
    let metadata = file
        .metadata()
        .map_err(|_| format!("cannot inspect {role}"))?;
    if !metadata.is_file() || metadata.len() > MAX_PEM_BYTES as u64 {
        return Err(format!("{role} must be a regular file of at most 256 KiB").into());
    }
    let mut bytes = Zeroizing::new(vec![0; metadata.len() as usize]);
    file.read_exact(&mut bytes)
        .map_err(|_| format!("cannot read {role}"))?;
    if file
        .read(&mut [0])
        .map_err(|_| format!("cannot read {role}"))?
        != 0
    {
        return Err(format!("{role} changed size during the check").into());
    }
    Ok(bytes)
}

pub fn check_files(files: CredentialFiles, min_days: u32, out: &Output) -> Outcome<()> {
    let cert = read(&files.cert, "operational certificate")?;
    let key = read(&files.key, "private key")?;
    let issuers = read(&files.issuers, "issuer bundle")?;
    let crl = files
        .crl
        .as_deref()
        .map(|p| read(p, "revocation list"))
        .transpose()?;
    let report = check(
        &cert,
        &key,
        &issuers,
        crl.as_ref().map(|v| v.as_slice()),
        SystemTime::now(),
        min_days,
    )
    .map_err(|e| Failure::local(e.to_string()))?;
    let expiry = ASN1Time::from_timestamp(report.expires_at)
        .map_err(|_| Failure::local("the expiry date is out of range"))?;
    let expiry = expiry
        .to_rfc2822()
        .map_err(|_| Failure::local("the expiry date is out of range"))?;
    out.row(
        || {
            format!(
                "Credentials ready\nLeaf SHA-256     {}\nIssuer SHA-256   {}\nValid through    {} ({} whole days)\nRevocation       {}",
                report.leaf_sha256,
                report.issuer_sha256,
                expiry,
                report.remaining_days,
                if report.crl_checked {
                    "checked against supplied CRL"
                } else {
                    "unknown (no CRL supplied)"
                }
            )
        },
        || {
            json!({
                "leaf_sha256": report.leaf_sha256.to_string(),
                "issuer_sha256": report.issuer_sha256.to_string(),
                "expires_at": report.expires_at,
                "remaining_days": report.remaining_days,
                "crl_checked": report.crl_checked,
            })
        },
    )?;
    Ok(())
}

#[cfg(feature = "sc-node")]
pub fn read_property(
    args: super::args::ScRead,
    timeout: Option<std::time::Duration>,
    out: &Output,
) -> Outcome<()> {
    use super::output::{reading_json, reading_text};
    use bacnet_kit::{
        client::Reading,
        sc_node::{Credentials, Node},
    };
    let files = args.files;
    let cert = read(&files.cert, "operational certificate")?;
    let key = read(&files.key, "private key")?;
    let issuers = read(&files.issuers, "issuer bundle")?;
    let crl = files
        .crl
        .as_deref()
        .map(|p| read(p, "node revocation list"))
        .transpose()?;
    let peer_crl = args
        .peer_crl
        .as_deref()
        .map(|p| read(p, "hub revocation list"))
        .transpose()?;
    let credentials = Credentials {
        certificate: &cert,
        key: &key,
        issuers: &issuers,
        crl: crl.as_ref().map(|v| v.as_slice()),
        peer_crl: peer_crl.as_ref().map(|v| v.as_slice()),
    };
    let timeout = timeout.unwrap_or(std::time::Duration::from_secs(5));
    let mut node =
        Node::new(args.uuid, credentials, timeout).map_err(|e| Failure::usage(e.to_string()))?;
    let answer = node.read(
        &args.primary,
        args.failover.as_deref(),
        args.target,
        &args.reference,
    )?;
    let failure = answer.primary_failure.map(|e| e.to_string());
    let reading = Reading {
        reference: args.reference,
        result: Ok(answer.value),
    };
    if let Some(failure) = &failure {
        eprintln!("bacnet-kit: primary hub: {failure}; used the failover hub");
    }
    out.row(
        || reading_text(&reading),
        || {
            let mut row = reading_json(&reading);
            row["hub"] = if failure.is_some() {
                "failover"
            } else {
                "primary"
            }
            .into();
            row["primary_failure"] = json!(failure);
            row
        },
    )?;
    Ok(())
}
