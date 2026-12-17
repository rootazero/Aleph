#[test]
fn framing_identity() {
    use aleph_protocol::framing as old;
    let _: aleph_framing::FrameError = old::encode_header(0, 4).unwrap_err();
    assert_eq!(old::HEADER_BYTES, 4);
    assert_eq!(old::DEFAULT_MAX_PAYLOAD_BYTES, 8_388_608);
    assert_eq!(old::encode_header(4, 4).unwrap(), [0, 0, 0, 4]);
}
