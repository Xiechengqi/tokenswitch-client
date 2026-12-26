//! Deliberately outside the regular suite. No stored server accounts, endpoint
//! overrides, redirected credentials, retry, raw captures or live status writes.
use crate::clients::oauth::trae::{fetch_model_detail, fetch_solo_groups};
use crate::domain::accounts::store::Account;
use crate::domain::providers::model::ProviderType;
use crate::domain::trae::{evidence::*, TraeAccountProfile, TraeProtocol, TRAE_CHAT_PATH};
use crate::proxy::{trae::TraeSseDecoder, trae_runtime};
use base64::Engine;
use rand::RngCore;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::time::Duration;

fn challenge(images: bool) -> (Value, String) {
    let mut bytes = [0u8; 8];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    if !images {
        let answer = hex::encode(bytes);
        return (
            json!(format!("Reply with exactly {answer} and nothing else.")),
            answer,
        );
    }
    // The order is only in the pixels. The prompt never contains the answer.
    let colors = [[255u8, 0, 0], [0, 255, 0], [0, 0, 255], [255, 255, 0]];
    let answer = bytes
        .iter()
        .map(|b| b"RGBY"[(b % 4) as usize] as char)
        .collect::<String>();
    let image = image::RgbImage::from_fn(512, 64, |x, _| {
        if x % 64 < 2 {
            image::Rgb([255; 3])
        } else {
            image::Rgb(colors[(bytes[x as usize / 64] % 4) as usize])
        }
    });
    let mut out = std::io::Cursor::new(Vec::new());
    image.write_to(&mut out, image::ImageFormat::Png).unwrap();
    let encoded = base64::engine::general_purpose::STANDARD.encode(out.into_inner());
    (
        json!([{"type":"text","text":"Read the eight colored squares from left to right. Use R for red, G for green, B for blue, Y for yellow. Reply with exactly eight letters, no spaces."},{"type":"image_url","image_url":{"url":format!("data:image/png;base64,{encoded}")}}]),
        answer,
    )
}

fn decode(bytes: &[u8], model: &str, lines: bool, answer: &str) -> bool {
    let mut decoder = TraeSseDecoder::new(model);
    if lines {
        decoder.enable_verified_lines();
    }
    for chunk in bytes.chunks(127) {
        if decoder
            .push_classified(bytes::Bytes::copy_from_slice(chunk))
            .is_err()
        {
            return false;
        }
    }
    if decoder.finish_classified().is_err() {
        return false;
    }
    decoder.into_chat_completion().is_ok_and(|result| {
        result["model"] == model
            && result["choices"][0]["finish_reason"] == "stop"
            && result["choices"][0]["message"]["content"]
                .as_str()
                .map(str::trim)
                == Some(answer)
    })
}

#[tokio::test]
#[ignore = "requires explicit live Trae SOLO probe inputs and consumes one generation"]
async fn trae_live_solo_evidence_probe() {
    assert!(
        std::env::var("TOKENSWITCH_TRAE_PROBE_REAL").as_deref() == Ok("1"),
        "live probe disabled"
    );
    let input = std::env::var("TOKENSWITCH_TRAE_PROBE_ACCOUNT").expect("missing probe account");
    let mut account: Account =
        serde_json::from_str(&input).unwrap_or_else(|_| panic!("invalid probe account"));
    account.raw = None;
    assert_eq!(account.provider_type, ProviderType::TraeSolo);
    assert!(!account.id.trim().is_empty() && account.auth_identity_generation > 0);
    let profile =
        TraeAccountProfile::parse(account.profile.as_ref()).expect("invalid probe profile");
    let token = account
        .access_token
        .as_deref()
        .filter(|s| !s.is_empty() && s.trim() == *s)
        .expect("missing probe token");
    let model = std::env::var("TOKENSWITCH_TRAE_PROBE_MODEL").expect("missing probe model");
    crate::domain::trae::validate_raw_model_name(&model).unwrap();
    let images = std::env::var("TOKENSWITCH_TRAE_PROBE_IMAGES").as_deref() == Ok("1");
    let http = crate::infra::http::direct_client_builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(90))
        .build()
        .unwrap();
    let timeout = Duration::from_secs(15);
    let base = fetch_model_detail(&http, &account, timeout)
        .await
        .expect("SOLO catalog failed");
    let work = trae_runtime::parse_trae_model_catalog(&base).expect("invalid detail");
    let (groups, function, digest) = if let Some(row) = work.raw_configs.get(&model) {
        (None, Function::SoloWorkLite, row_digest(row))
    } else {
        let groups = fetch_solo_groups(&http, &account, timeout)
            .await
            .expect("SOLO group lookup failed");
        let row = agent_rows(&groups)
            .unwrap()
            .iter()
            .find(|row| row["name"] == model)
            .expect("model unavailable");
        let digest = row_digest(row);
        (Some(groups), Function::SoloAgentRemote, digest)
    };
    // A candidate is local to this verification request. It cannot be
    // published until the full captured response satisfies the challenge.
    let mut receipt = Receipt {
        binding: binding(&profile, &account.id, account.auth_identity_generation),
        model: model.clone(),
        function,
        row_sha256: digest,
        observed_at_ms: crate::infra::time::now_ms() as i64,
        images,
        lines: false,
        omit_config_name_pair_sha256: None,
        stable_session_pair_sha256: None,
        stream_sha256: String::new(),
    };
    let catalog = trae_runtime::parse_sources(
        Directory {
            base,
            groups,
            receipts: vec![receipt.clone()],
        },
        false,
    )
    .unwrap();
    let cap = catalog
        .capabilities
        .get(&model)
        .expect("model is not eligible");
    assert_eq!(cap.solo.function, function);
    assert_eq!(cap.solo.images, images);
    let (content, answer) = challenge(images);
    let payload = crate::proxy::trae::build_trae_payload(
        &json!({"model":model,"messages":[{"role":"user","content":content}]}),
        &model,
        cap,
    )
    .unwrap();
    let protocol = TraeProtocol::for_provider(ProviderType::TraeSolo).unwrap();
    let mut request = http
        .post(format!("{}{TRAE_CHAT_PATH}", protocol.agent_origin))
        .json(&payload);
    for (name, value) in protocol.headers(&profile, token, true) {
        request = request.header(name, value);
    }
    let mut response = request
        .send()
        .await
        .unwrap_or_else(|_| panic!("SOLO generation failed"));
    assert_eq!(response.status(), reqwest::StatusCode::OK);
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .unwrap_or_else(|_| panic!("incomplete upstream response"))
    {
        assert!(
            bytes.len() + chunk.len() <= 4 * 1024 * 1024,
            "probe stream too large"
        );
        bytes.extend_from_slice(&chunk);
    }
    let named = decode(&bytes, &model, false, &answer);
    let lines = decode(&bytes, &model, true, &answer);
    assert!(
        named ^ lines,
        "no unique verified dialect and challenge answer"
    );
    receipt.lines = lines;
    receipt.stream_sha256 = hex::encode(Sha256::digest(&bytes));
    println!(
        "TOKENSWITCH_TRAE_SOLO_RECEIPTS={}",
        serde_json::to_string(&[receipt]).unwrap()
    );
}

#[test]
fn trae_probe_requires_terminal_and_matching_challenge() {
    let (content, answer) = challenge(true);
    assert_eq!(answer.len(), 8);
    assert!(!content[0]["text"].as_str().unwrap().contains(&answer));
    assert!(content[1]["image_url"]["url"]
        .as_str()
        .unwrap()
        .starts_with("data:image/png;base64,iVBOR"));
    let bytes = b"data:{\"response\":\"result\"}\ndata:[DONE]\n";
    assert!(decode(bytes, "sample", true, "result"));
    assert!(!decode(bytes, "sample", true, "wrong"));
    assert!(!decode(bytes, "sample", false, "result"));
    assert!(!decode(
        b"data:{\"response\":\"result\"}\n",
        "sample",
        true,
        "result"
    ));
}
