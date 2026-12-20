pub fn inspect(bytes: &[u8]) -> Result<mf_types::Receipt<'_>, mf_types::Reason> {
    mf_types::Receipt::read(bytes)
}
