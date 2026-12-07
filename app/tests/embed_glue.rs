//! The glue between igimg, igembed and igcore's `Embed`.

mod common;

use igcore::scan::Embed;
use imagegrouper::embed::ModelEmbed;

#[test]
fn the_glue_is_preprocess_then_the_model() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("chart.jpg");
    common::save(&common::bar_chart(7), &p);
    let model = ModelEmbed::new(2);
    let got = model.embed(&p).unwrap();
    let pre = igimg::preprocess(&p).unwrap();
    let want = igembed::Embedder::new(1).embed(&pre.tensor).unwrap();
    assert_eq!(got.vector, want);
    assert_eq!((got.width, got.height), (520, 400));
    assert_eq!(got.format, "JPEG");
    let n: f32 = got.vector.iter().map(|x| x * x).sum::<f32>().sqrt();
    assert!((n - 1.0).abs() < 1e-5);
}

#[test]
fn an_unreadable_file_is_an_error() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("junk.png");
    std::fs::write(&p, b"junk").unwrap();
    let model = ModelEmbed::new(1);
    assert!(model.embed(&p).is_err());
    assert!(model.embed(&dir.path().join("missing.png")).is_err());
    // No session is needed for a file that does not decode.
    model.warm_up().unwrap();
}

#[test]
fn edited_copies_score_above_unrelated_kinds() {
    let dir = tempfile::tempdir().unwrap();
    let files = common::album(dir.path(), "page", &common::text_page(1));
    let other = dir.path().join("sky.png");
    common::save(&common::sky(2), &other);
    let model = ModelEmbed::new(2);
    let v: Vec<[f32; 384]> = files
        .iter()
        .map(|p| model.embed(p).unwrap().vector)
        .collect();
    let o = model.embed(&other).unwrap().vector;
    let cos = |a: &[f32; 384], b: &[f32; 384]| a.iter().zip(b).map(|(x, y)| x * y).sum::<f32>();
    let same = cos(&v[0], &v[1]).min(cos(&v[0], &v[2]));
    let unrelated = cos(&v[0], &o);
    assert!(same > unrelated + 0.2, "same {same}, unrelated {unrelated}");
}
