pub fn encode(view: mf_types::NanViewDigest) {
    let _ = mf_types::OrderedRoot(view).encode_external();
}
