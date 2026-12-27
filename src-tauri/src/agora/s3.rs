//! Agora S3-compatible object storage adapter with AWS Signature Version 4.
//!
//! Stores binary payloads, uploads, attachments, and snapshots in Agora S3
//! (`s3:{bucket}/{object_key}`), while recording authoritative metadata,
//! ownership scope, size, and SHA-256 checksum in Agora PostgreSQL (`hd_blobs`).

use super::pg::{AgoraPg, PgInt};
use chrono::Utc;
use hmac::{Hmac, Mac};
use reqwest::Client;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

type HmacSha256 = Hmac<Sha256>;

pub const DEFAULT_MAX_BLOB_BYTES: usize = 32 * 1024 * 1024;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BlobMeta {
    pub id: String,
    pub bucket: String,
    pub object_key: String,
    pub owner_scope: String,
    pub project_id: Option<String>,
    pub content_type: String,
    pub size_bytes: i64,
    pub sha256: String,
    pub status: String,
    pub created_by: String,
    pub created_at: String,
}

#[derive(Clone)]
pub struct AgoraS3 {
    endpoint: String,
    bucket: String,
    access_key: String,
    secret_key: String,
    region: String,
    http: Client,
}

fn sha256_hex(data: &[u8]) -> String {
    hex::encode(Sha256::digest(data))
}

fn hmac_sha256(key: &[u8], data: &[u8]) -> Vec<u8> {
    let mut mac = HmacSha256::new_from_slice(key).expect("HMAC accepts any key length");
    mac.update(data);
    mac.finalize().into_bytes().to_vec()
}

fn signing_key(secret: &str, date_stamp: &str, region: &str, service: &str) -> Vec<u8> {
    let k_date = hmac_sha256(format!("AWS4{secret}").as_bytes(), date_stamp.as_bytes());
    let k_region = hmac_sha256(&k_date, region.as_bytes());
    let k_service = hmac_sha256(&k_region, service.as_bytes());
    hmac_sha256(&k_service, b"aws4_request")
}

fn uri_encode(input: &str, encode_slash: bool) -> String {
    let mut out = String::with_capacity(input.len());
    for b in input.bytes() {
        let keep = b.is_ascii_alphanumeric()
            || matches!(b, b'-' | b'_' | b'.' | b'~')
            || (!encode_slash && b == b'/');
        if keep {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn extract_host_port(endpoint: &str) -> String {
    let stripped = endpoint
        .strip_prefix("https://")
        .or_else(|| endpoint.strip_prefix("http://"))
        .unwrap_or(endpoint);
    stripped.split('/').next().unwrap_or(stripped).to_string()
}

impl AgoraS3 {
    pub fn new(
        endpoint: String,
        bucket: String,
        access_key: String,
        secret_key: String,
        region: String,
    ) -> Self {
        let http = Client::builder()
            .no_proxy()
            .timeout(std::time::Duration::from_secs(30))
            .build()
            .unwrap_or_else(|_| Client::new());
        Self {
            endpoint: endpoint.trim_end_matches('/').to_string(),
            bucket,
            access_key,
            secret_key,
            region,
            http,
        }
    }

    pub fn bucket(&self) -> &str {
        &self.bucket
    }

    fn sign_headers(
        &self,
        method: &str,
        canonical_uri: &str,
        canonical_query: &str,
        payload_hash: &str,
        extra_headers: &[(&str, &str)],
    ) -> (String, Vec<(String, String)>) {
        let now = Utc::now();
        let amz_date = now.format("%Y%m%dT%H%M%SZ").to_string();
        let date_stamp = now.format("%Y%m%d").to_string();
        let host = extract_host_port(&self.endpoint);

        let mut hdrs: Vec<(String, String)> = vec![
            ("host".into(), host),
            ("x-amz-content-sha256".into(), payload_hash.into()),
            ("x-amz-date".into(), amz_date.clone()),
        ];
        for (k, v) in extra_headers {
            hdrs.push((k.to_lowercase(), v.trim().to_string()));
        }
        hdrs.sort_by(|a, b| a.0.cmp(&b.0));

        let canonical_headers = hdrs
            .iter()
            .map(|(k, v)| format!("{k}:{v}\n"))
            .collect::<String>();
        let signed_headers = hdrs
            .iter()
            .map(|(k, _)| k.as_str())
            .collect::<Vec<_>>()
            .join(";");

        let canonical_request = format!(
            "{method}\n{canonical_uri}\n{canonical_query}\n{canonical_headers}\n{signed_headers}\n{payload_hash}"
        );
        let scope = format!("{date_stamp}/{}/s3/aws4_request", self.region);
        let string_to_sign = format!(
            "AWS4-HMAC-SHA256\n{amz_date}\n{scope}\n{}",
            sha256_hex(canonical_request.as_bytes())
        );
        let k_sign = signing_key(&self.secret_key, &date_stamp, &self.region, "s3");
        let signature = hex::encode(hmac_sha256(&k_sign, string_to_sign.as_bytes()));
        let auth = format!(
            "AWS4-HMAC-SHA256 Credential={}/{scope}, SignedHeaders={signed_headers}, Signature={signature}",
            self.access_key
        );

        let mut out_hdrs = hdrs;
        out_hdrs.push(("authorization".into(), auth));
        (amz_date, out_hdrs)
    }

    pub async fn health_check(&self) -> Result<(), String> {
        let url = format!("{}/minio/health/live", self.endpoint);
        let resp = self
            .http
            .get(&url)
            .timeout(std::time::Duration::from_secs(3))
            .send()
            .await
            .map_err(|e| format!("agora s3 health: {e}"))?;
        if resp.status().is_success() {
            Ok(())
        } else {
            Err(format!("agora s3 health HTTP {}", resp.status()))
        }
    }

    pub async fn ensure_bucket(&self) -> Result<(), String> {
        let uri = format!("/{}", uri_encode(&self.bucket, false));
        let payload_hash = sha256_hex(b"");
        let (_, hdrs) = self.sign_headers("PUT", &uri, "", &payload_hash, &[]);
        let mut req = self.http.put(format!("{}{uri}", self.endpoint));
        for (k, v) in hdrs {
            if k != "host" {
                req = req.header(k, v);
            }
        }
        let resp = req
            .send()
            .await
            .map_err(|e| format!("agora s3 ensure_bucket: {e}"))?;
        let st = resp.status().as_u16();
        if (200..300).contains(&st) || st == 409 {
            Ok(())
        } else {
            let body = resp.text().await.unwrap_or_default();
            Err(format!("agora s3 create bucket HTTP {st}: {body}"))
        }
    }

    pub async fn put_object_raw(
        &self,
        object_key: &str,
        content_type: &str,
        bytes: &[u8],
    ) -> Result<String, String> {
        let clean_key = object_key.trim_start_matches('/');
        if clean_key.contains("..") {
            return Err("Invalid object key (path traversal denied)".into());
        }
        let uri = format!(
            "/{}/{}",
            uri_encode(&self.bucket, false),
            uri_encode(clean_key, false)
        );
        let payload_hash = sha256_hex(bytes);
        let (_, hdrs) = self.sign_headers(
            "PUT",
            &uri,
            "",
            &payload_hash,
            &[("content-type", content_type)],
        );
        let mut req = self
            .http
            .put(format!("{}{uri}", self.endpoint))
            .body(bytes.to_vec());
        for (k, v) in hdrs {
            if k != "host" {
                req = req.header(k, v);
            }
        }
        let resp = req
            .send()
            .await
            .map_err(|e| format!("agora s3 put_object: {e}"))?;
        if !resp.status().is_success() {
            let st = resp.status();
            let body = resp.text().await.unwrap_or_default();
            return Err(format!("agora s3 put HTTP {st}: {body}"));
        }
        Ok(payload_hash)
    }

    pub async fn get_object_raw(&self, object_key: &str) -> Result<Vec<u8>, String> {
        let clean_key = object_key.trim_start_matches('/');
        let uri = format!(
            "/{}/{}",
            uri_encode(&self.bucket, false),
            uri_encode(clean_key, false)
        );
        let payload_hash = sha256_hex(b"");
        let (_, hdrs) = self.sign_headers("GET", &uri, "", &payload_hash, &[]);
        let mut req = self.http.get(format!("{}{uri}", self.endpoint));
        for (k, v) in hdrs {
            if k != "host" {
                req = req.header(k, v);
            }
        }
        let resp = req
            .send()
            .await
            .map_err(|e| format!("agora s3 get_object: {e}"))?;
        if !resp.status().is_success() {
            return Err(format!("agora s3 get HTTP {}", resp.status()));
        }
        let data = resp
            .bytes()
            .await
            .map_err(|e| format!("agora s3 read bytes: {e}"))?;
        Ok(data.to_vec())
    }

    pub async fn delete_object_raw(&self, object_key: &str) -> Result<(), String> {
        let clean_key = object_key.trim_start_matches('/');
        let uri = format!(
            "/{}/{}",
            uri_encode(&self.bucket, false),
            uri_encode(clean_key, false)
        );
        let payload_hash = sha256_hex(b"");
        let (_, hdrs) = self.sign_headers("DELETE", &uri, "", &payload_hash, &[]);
        let mut req = self.http.delete(format!("{}{uri}", self.endpoint));
        for (k, v) in hdrs {
            if k != "host" {
                req = req.header(k, v);
            }
        }
        let resp = req
            .send()
            .await
            .map_err(|e| format!("agora s3 delete_object: {e}"))?;
        let st = resp.status().as_u16();
        if (200..300).contains(&st) || st == 404 {
            Ok(())
        } else {
            Err(format!("agora s3 delete HTTP {st}"))
        }
    }

    /// Generate a short-lived SigV4 presigned GET URL.
    pub fn presign_get(&self, object_key: &str, ttl_secs: u64) -> String {
        let clean_key = object_key.trim_start_matches('/');
        let uri = format!(
            "/{}/{}",
            uri_encode(&self.bucket, false),
            uri_encode(clean_key, false)
        );
        let now = Utc::now();
        let amz_date = now.format("%Y%m%dT%H%M%SZ").to_string();
        let date_stamp = now.format("%Y%m%d").to_string();
        let host = extract_host_port(&self.endpoint);
        let scope = format!("{date_stamp}/{}/s3/aws4_request", self.region);
        let cred = format!("{}/{scope}", self.access_key);

        let mut qparams = vec![
            ("X-Amz-Algorithm", "AWS4-HMAC-SHA256".to_string()),
            ("X-Amz-Credential", cred),
            ("X-Amz-Date", amz_date.clone()),
            ("X-Amz-Expires", ttl_secs.clamp(1, 86400).to_string()),
            ("X-Amz-SignedHeaders", "host".to_string()),
        ];
        qparams.sort_by(|a, b| a.0.cmp(b.0));
        let canonical_query = qparams
            .iter()
            .map(|(k, v)| format!("{}={}", uri_encode(k, true), uri_encode(v, true)))
            .collect::<Vec<_>>()
            .join("&");

        let canonical_request = format!(
            "GET\n{uri}\n{canonical_query}\nhost:{host}\n\nhost\nUNSIGNED-PAYLOAD"
        );
        let string_to_sign = format!(
            "AWS4-HMAC-SHA256\n{amz_date}\n{scope}\n{}",
            sha256_hex(canonical_request.as_bytes())
        );
        let k_sign = signing_key(&self.secret_key, &date_stamp, &self.region, "s3");
        let signature = hex::encode(hmac_sha256(&k_sign, string_to_sign.as_bytes()));
        format!("{}{uri}?{canonical_query}&X-Amz-Signature={signature}", self.endpoint)
    }

    /// Upload a blob with size-limit check, SHA-256 verification, and metadata registration.
    /// Marks `status='available'` in `hd_blobs` ONLY after the S3 upload succeeds.
    pub async fn put_blob(
        &self,
        pg: &AgoraPg,
        owner_scope: &str,
        project_id: Option<&str>,
        filename: &str,
        content_type: &str,
        bytes: &[u8],
        created_by: &str,
        max_bytes: usize,
    ) -> Result<BlobMeta, String> {
        if bytes.len() > max_bytes {
            return Err(format!(
                "Blob size {} exceeds limit {} bytes",
                bytes.len(),
                max_bytes
            ));
        }
        let id = format!("blob_{}", uuid::Uuid::new_v4().simple());
        let safe_name: String = filename
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
            .take(80)
            .collect();
        let safe_name = if safe_name.is_empty() {
            "artifact.bin".into()
        } else {
            safe_name
        };
        let object_key = format!("{owner_scope}/{id}-{safe_name}");
        let sha256 = sha256_hex(bytes);
        let now = Utc::now().to_rfc3339();
        let size_i64 = bytes.len() as i64;
        let size_p = PgInt(size_i64);
        let proj = project_id.map(String::from);

        // Record pending row first, then upload, then flip status='available'.
        pg.execute(
            "INSERT INTO hd_blobs (id, bucket, object_key, owner_scope, project_id, content_type, size_bytes, sha256, status, created_by, created_at)
             VALUES ($1,$2,$3,$4,$5,$6,$7,$8,'pending',$9,$10)",
            &[
                &id,
                &self.bucket,
                &object_key,
                &owner_scope,
                &proj,
                &content_type,
                &size_p,
                &sha256,
                &created_by,
                &now,
            ],
        )
        .await?;

        self.ensure_bucket().await?;
        let uploaded_hash = match self.put_object_raw(&object_key, content_type, bytes).await {
            Ok(h) => h,
            Err(e) => {
                let _ = pg
                    .execute("UPDATE hd_blobs SET status = 'failed' WHERE id = $1", &[&id])
                    .await;
                return Err(e);
            }
        };
        if uploaded_hash != sha256 {
            return Err("SHA-256 mismatch during upload".into());
        }
        pg.execute(
            "UPDATE hd_blobs SET status = 'available' WHERE id = $1",
            &[&id],
        )
        .await?;

        Ok(BlobMeta {
            id,
            bucket: self.bucket.clone(),
            object_key,
            owner_scope: owner_scope.into(),
            project_id: proj,
            content_type: content_type.into(),
            size_bytes: size_i64,
            sha256,
            status: "available".into(),
            created_by: created_by.into(),
            created_at: now,
        })
    }

    pub async fn get_blob(
        &self,
        pg: &AgoraPg,
        blob_id: &str,
        allowed_projects: Option<&[String]>,
    ) -> Result<(BlobMeta, Vec<u8>), String> {
        let row = pg
            .query_opt(
                "SELECT id, bucket, object_key, owner_scope, project_id, content_type, size_bytes, sha256, status, created_by, created_at
                 FROM hd_blobs WHERE id = $1",
                &[&blob_id],
            )
            .await?
            .ok_or_else(|| "Blob not found".to_string())?;
        let meta = BlobMeta {
            id: row.get(0),
            bucket: row.get(1),
            object_key: row.get(2),
            owner_scope: row.get(3),
            project_id: row.get(4),
            content_type: row.get(5),
            size_bytes: row.get::<_, PgInt>(6).0,
            sha256: row.get(7),
            status: row.get(8),
            created_by: row.get(9),
            created_at: row.get(10),
        };
        if meta.status != "available" {
            return Err(format!("Blob is not available (status={})", meta.status));
        }
        if let Some(allowed) = allowed_projects {
            if let Some(proj) = &meta.project_id {
                if !allowed.iter().any(|p| p == proj) {
                    return Err("Forbidden: blob outside authorized project scope".into());
                }
            }
        }
        let bytes = self.get_object_raw(&meta.object_key).await?;
        let actual = sha256_hex(&bytes);
        if actual != meta.sha256 {
            return Err("Blob integrity check failed (SHA-256 mismatch)".into());
        }
        Ok((meta, bytes))
    }

    pub async fn delete_blob(&self, pg: &AgoraPg, blob_id: &str) -> Result<(), String> {
        if let Some(row) = pg
            .query_opt("SELECT object_key FROM hd_blobs WHERE id = $1", &[&blob_id])
            .await?
        {
            let key: String = row.get(0);
            let _ = self.delete_object_raw(&key).await;
            pg.execute("DELETE FROM hd_blobs WHERE id = $1", &[&blob_id])
                .await?;
        }
        Ok(())
    }
}
