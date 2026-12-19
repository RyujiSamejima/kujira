//! LSP を使うかどうか。didOpen は全文送信なので巨大ファイルでは使わない。

#[derive(Clone, Copy, Debug)]
pub struct LspPolicy {
    /// これを超えるファイルでは LSP を起動しない(既定 16 MiB。根拠のない仮置き)
    pub max_bytes: u64,
}

impl Default for LspPolicy {
    fn default() -> Self {
        Self { max_bytes: 16 << 20 }
    }
}

impl LspPolicy {
    pub fn allows(&self, file_bytes: u64) -> bool {
        file_bytes <= self.max_bytes
    }
}
