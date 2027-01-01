use super::{ErrorData, Handler, McpCode, McpFailure, McpRequest, McpResult, unified};
use rmcp::{RoleServer, service::RequestContext};

fn file_name(file: &velune_mcp::ChatGptFile) -> String {
    file.file_name
        .clone()
        .unwrap_or_else(|| match file.mime_type.as_deref() {
            Some("image/png") => format!("{}.png", file.file_id),
            Some("image/jpeg") => format!("{}.jpg", file.file_id),
            Some("image/gif") => format!("{}.gif", file.file_id),
            Some("image/webp") => format!("{}.webp", file.file_id),
            _ => file.file_id.clone(),
        })
}

fn chatgpt_file_url(url: &reqwest::Url) -> bool {
    url.scheme() == "https"
        && url.port_or_known_default() == Some(443)
        && url.username().is_empty()
        && url.password().is_none()
        && url.host_str().is_some_and(|host| {
            host == "oaiusercontent.com"
                || host.ends_with(".oaiusercontent.com")
                || host == "oaisdmntprjapaneast.blob.core.windows.net"
                || (host == "chatgpt.com"
                    && url.path() == "/backend-api/estuary/content"
                    && url
                        .query_pairs()
                        .any(|(key, value)| key == "sig" && !value.is_empty()))
        })
}

pub(super) fn redirects() -> reqwest::redirect::Policy {
    reqwest::redirect::Policy::custom(|attempt| {
        if attempt.previous().len() < 5 && chatgpt_file_url(attempt.url()) {
            attempt.follow()
        } else {
            attempt.error("unexpected ChatGPT file redirect")
        }
    })
}

impl Handler {
    pub(super) async fn attach_chatgpt_file(
        &self,
        upload: velune_mcp::ChatGptAttach,
        context: &RequestContext<RoleServer>,
    ) -> McpResult {
        use base64::Engine as _;
        use unified::Backend as _;
        let receipt = self
            .execute(
                McpRequest::AttachmentReceipt(velune_mcp::AttachmentReceipt {
                    device: upload.device.clone(),
                    conversation_ref: upload.conversation_ref.clone(),
                    file_id: upload.file.file_id.clone(),
                }),
                context,
            )
            .await?;
        if receipt["attachment_ref"].is_string() {
            return Ok(receipt);
        }
        let name = file_name(&upload.file);
        let bytes = self
            .download_chatgpt_file(&upload.file.download_url)
            .await
            .map_err(|error| {
                McpFailure::new(
                    if error.code == ErrorData::invalid_params("", None).code {
                        McpCode::InvalidArgument
                    } else {
                        McpCode::Unavailable
                    },
                    "无法下载 ChatGPT 附件",
                )
            })?;
        self.execute(
            McpRequest::AttachFile {
                upload: velune_mcp::Attach {
                    device: upload.device,
                    conversation_ref: upload.conversation_ref,
                    name,
                    bytes: base64::engine::general_purpose::STANDARD.encode(bytes),
                },
                file_id: upload.file.file_id,
            },
            context,
        )
        .await
    }

    async fn download_chatgpt_file(&self, download_url: &str) -> Result<Vec<u8>, ErrorData> {
        let url = reqwest::Url::parse(download_url)
            .map_err(|_| ErrorData::invalid_params("invalid ChatGPT file URL", None))?;
        if !chatgpt_file_url(&url) {
            return Err(ErrorData::invalid_params(
                format!(
                    "expected a ChatGPT file download URL (received {}://{})",
                    url.scheme(),
                    url.host_str().unwrap_or("(no host)"),
                ),
                None,
            ));
        }
        #[cfg(test)]
        if let Some(download) = self.fixture_download {
            return download(download_url);
        }
        let download_error =
            || ErrorData::internal_error("unable to download the attached ChatGPT file", None);
        let mut response = self
            .file_downloads
            .get(url)
            .send()
            .await
            .map_err(|_| download_error())?;
        if !response.status().is_success() {
            return Err(ErrorData::internal_error(
                format!(
                    "ChatGPT file endpoint returned HTTP {}",
                    response.status().as_u16()
                ),
                None,
            ));
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|_| download_error())? {
            if bytes.len() + chunk.len() > velune_mcp::MAX_ATTACHMENT_BYTES {
                return Err(ErrorData::invalid_params("attachment exceeds 20 MiB", None));
            }
            bytes.extend_from_slice(&chunk);
        }
        Ok(bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chatgpt_files_use_https_delivery_endpoints_without_userinfo() {
        for (address, expected) in [
            (
                "https://chatgpt.com/backend-api/estuary/content?id=fixture&sig=test",
                true,
            ),
            ("https://files.oaiusercontent.com/file-fixture", true),
            (
                "https://oaisdmntprjapaneast.blob.core.windows.net/synthetic/file",
                true,
            ),
            (
                "https://other-storage.blob.core.windows.net/synthetic/file",
                false,
            ),
            (
                "https://chatgpt.com/backend-api/estuary/content?id=fixture",
                false,
            ),
            ("https://chatgpt.com/backend-api/other?sig=test", false),
            (
                "https://files.oaiusercontent.com.example.com/file-fixture",
                false,
            ),
            (
                "https://name@chatgpt.com/backend-api/estuary/content?sig=test",
                false,
            ),
            ("http://files.oaiusercontent.com/file-fixture", false),
        ] {
            assert_eq!(
                chatgpt_file_url(&reqwest::Url::parse(address).unwrap()),
                expected,
                "{address}"
            );
        }
    }
}
