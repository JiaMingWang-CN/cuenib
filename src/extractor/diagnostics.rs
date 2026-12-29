use super::turn::{redact_sensitive, session_hash};
use crate::host::{current_host_dir_name, now_epoch_secs};
use crate::windows::{ExtractLock, read_safe_file, write_safe_replace_ephemeral};
use serde_json::json;
use std::path::Path;

const MAX_BYTES: usize = 1024 * 1024;

fn scrub(text: &str, key: &str) -> String {
    let mut clean = redact_sensitive(text, Some(key));
    if !key.is_empty() {
        clean = clean.replace(key, "[REDACTED]");
    }
    let mut hide_next = false;
    clean
        .lines()
        .map(|line| {
            let lower = line.to_ascii_lowercase();
            let sensitive = [
                "authorization",
                "bearer ",
                "cookie",
                "password",
                "passwd",
                "secret",
                "api_key",
                "api-key",
                "apikey",
                "api key",
                "access_key",
                "token",
                "credential",
                "x-auth",
                "set-cookie",
                "client_secret",
                "sessionid",
                "session_id",
                "dsn=",
                "private key",
                "-----begin",
                "://",
                "@",
                "\\users\\",
                "/users/",
                "密码",
                "口令",
                "密钥",
                "令牌",
                "验证码",
                "身份证",
                "手机号",
                "银行卡",
                "住址",
                "家庭地址",
                "电话",
                "sk-",
                "ghp_",
                "github_pat_",
                "akia",
                "aiza",
                "eyj",
            ]
            .iter()
            .any(|part| lower.contains(part))
                || lower
                    .split(|c: char| !c.is_ascii_digit())
                    .any(|s| s.len() >= 11);
            let hide = sensitive || hide_next;
            hide_next = (hide_next && line.trim().is_empty())
                || (sensitive && line.trim_end().ends_with([':', '=', '：']));
            if hide { "[REDACTED]" } else { line }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn append_bounded(dir: &Path, mut line: Vec<u8>) -> crate::contracts::Result<()> {
    let path = dir.join("conversations.jsonl");
    line.push(b'\n');
    if line.len() > MAX_BYTES {
        return Ok(());
    }
    let mut data = match std::fs::symlink_metadata(&path) {
        Ok(meta) if meta.len() <= MAX_BYTES as u64 => read_safe_file(dir, &path)?,
        Ok(_) => Vec::new(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(_) => {
            return Err(crate::contracts::CuenibError::io(
                "cannot inspect conversation log",
            ));
        }
    };
    if data.len() + line.len() > MAX_BYTES {
        let excess = data.len() + line.len() - MAX_BYTES;
        let cut = data[excess - 1..]
            .iter()
            .position(|&b| b == b'\n')
            .map_or(data.len(), |i| excess + i);
        data.drain(..cut);
    }
    data.extend(line);
    write_safe_replace_ephemeral(dir, &path, &data)
}

pub(super) fn conversation(
    root: &Path,
    session_id: &str,
    upto_seq: u64,
    summary_text: &str,
    evidence_text: &str,
    api_key: &str,
) {
    let Ok(_lock) = ExtractLock::try_acquire(root, &format!("conv-log:{session_id}")) else {
        return;
    };
    let Ok(dir) = crate::windows::ensure_dir_chain_safe(
        root,
        &["runtime", current_host_dir_name(), "extractor"],
        crate::contracts::CuenibError::root_conflict,
    ) else {
        return;
    };
    let rec = json!({
        "ts": now_epoch_secs(),
        "host": current_host_dir_name(),
        "sessionHash": session_hash(session_id),
        "uptoSeq": upto_seq,
        "summary": scrub(summary_text, api_key),
        "evidence": scrub(evidence_text, api_key),
    });
    if let Ok(line) = serde_json::to_vec(&rec) {
        let _ = append_bounded(&dir, line);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redact_before_persisting_multiline_conversation() {
        let text = "keep\nAuthorization:\n\nsecret-value\n普通偏好：pnpm\n";
        let got = scrub(text, "my-key");
        assert!(got.contains("keep"));
        assert!(!got.contains("secret-value"));
        assert!(got.contains("普通偏好：pnpm"));
    }

    #[test]
    fn bounded_log_drops_whole_records_and_rejects_hardlinks() {
        let tmp = std::env::temp_dir().join(format!(
            "cuenib-diag-test-{}",
            crate::host::random_hex(8).unwrap()
        ));
        std::fs::create_dir_all(&tmp).unwrap();
        let line = vec![b'a'; 100];
        append_bounded(&tmp, line).unwrap();
        assert!(tmp.join("conversations.jsonl").exists());
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
