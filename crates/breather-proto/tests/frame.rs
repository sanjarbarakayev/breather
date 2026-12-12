use std::io::{Cursor, ErrorKind};

use breather_proto::{Request, read_frame, write_frame};

#[test]
fn roundtrip_request() {
    let req = Request::Samples { since_ms: 42 };
    let mut buf = Vec::new();
    write_frame(&mut buf, &req).unwrap();
    let back: Request = read_frame(&mut Cursor::new(buf)).unwrap();
    assert_eq!(back, req);
}

#[test]
fn runs_request_round_trips() {
    let req = Request::Runs {
        kind: "tsc".into(),
        project: Some("breather".into()),
        limit: 20,
    };
    let mut buf = Vec::new();
    write_frame(&mut buf, &req).unwrap();
    let back: Request = read_frame(&mut Cursor::new(buf)).unwrap();
    assert_eq!(back, req);
}

#[test]
fn oversized_frame_rejected() {
    let mut r = Cursor::new(vec![0x00, 0x80, 0x00, 0x01]);
    let err = read_frame::<_, Request>(&mut r).unwrap_err();
    assert_eq!(err.kind(), ErrorKind::InvalidData);
}

#[test]
fn bad_json_rejected() {
    let mut bytes = 3u32.to_be_bytes().to_vec();
    bytes.extend_from_slice(b"{x}");
    let err = read_frame::<_, Request>(&mut Cursor::new(bytes)).unwrap_err();
    assert_eq!(err.kind(), ErrorKind::InvalidData);
}

#[test]
fn truncated_frame_errors() {
    let mut bytes = 10u32.to_be_bytes().to_vec();
    bytes.extend_from_slice(b"abcd");
    let err = read_frame::<_, Request>(&mut Cursor::new(bytes)).unwrap_err();
    assert_eq!(err.kind(), ErrorKind::UnexpectedEof);
}

#[test]
fn roundtrip_response_variants() {
    use breather_proto::{CostRow, Response};
    for resp in [
        Response::Samples(vec![]),
        Response::Costs(vec![CostRow {
            kind: "tsc".into(),
            project: None,
            runs: 1,
            p90_peak: 2,
            p50_ms: 0,
        }]),
        Response::Error("boom".into()),
    ] {
        let mut buf = Vec::new();
        write_frame(&mut buf, &resp).unwrap();
        let back: Response = read_frame(&mut Cursor::new(buf)).unwrap();
        assert_eq!(back, resp);
    }
}
