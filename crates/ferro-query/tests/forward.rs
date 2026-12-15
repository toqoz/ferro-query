use ferro_query::{
    forward::{ForwardPage, ForwardPager},
    paging::{PageError, Viewport},
};
use std::time::Instant;

type Feed = ForwardPager<String, String, u32, &'static str>;

fn feed() -> Feed {
    Feed::new(3.try_into().unwrap(), 1, 3, 2)
}

#[test]
fn bounded_chain_shares_requests_and_discards_obsolete_tokens() {
    let mut p = feed();
    let t = Instant::now();
    let a = p.observe("a".into(), None, t);
    let b = p.observe("a".into(), None, t);
    for n in 0..4 {
        let job = p.take_ready(t).unwrap();
        let token = (n > 0).then(|| format!("token-{n}"));
        assert_eq!(job.key().anchor, token);
        assert!(p.take_ready(t).is_none());
        p.complete(
            job,
            Ok(ForwardPage {
                items: (n * 3..n * 3 + 3).collect(),
                next: Some(format!("token-{}", n + 1)),
            }),
        );
        for id in [a, b] {
            let s = p.snapshot(id, t).unwrap();
            let end = n * 3 + 3;
            let rows = &s.value.unwrap().items;
            assert_eq!(rows, &(end.saturating_sub(6)..end).collect::<Vec<_>>());
            assert_eq!(
                p.visible(id, s.data_revision.unwrap(), rows.len() - 1..rows.len(), t),
                Viewport::Shifted
            );
        }
    }
    let late = p.take_ready(t).unwrap();
    p.refresh(t);
    assert!(!p.complete(
        late,
        Ok(ForwardPage {
            items: vec![99],
            next: None
        })
    ));
    let head = p.take_ready(t).unwrap();
    assert_eq!(head.key().anchor, None);
    p.complete(
        head,
        Ok(ForwardPage {
            items: vec![100],
            next: None,
        }),
    );
    assert_eq!(p.snapshot(a, t).unwrap().value.unwrap().items, [100]);
    let before = p.snapshot(a, t).unwrap();
    assert!(p.set_filter(a, "b".into(), t));
    let during = p.snapshot(a, t).unwrap();
    assert!(during.previous);
    assert_eq!(during.data_revision, before.data_revision);
    assert_eq!(
        p.visible(a, before.data_revision.unwrap(), 0..1, t),
        Viewport::Ignored
    );
    assert!(p.set_filter_with(a, "c".into(), Default::default(), t));
    assert!(p.snapshot(a, t).unwrap().value.is_none());
    p.unsubscribe(a);
    p.unsubscribe(b);
    assert!(p.take_ready(t).is_none());
}

#[test]
fn stalled_token_is_an_error_and_preserves_the_previous_page() {
    let mut p = feed();
    let t = Instant::now();
    let id = p.observe("a".into(), None, t);
    let head = p.take_ready(t).unwrap();
    p.complete(
        head,
        Ok(ForwardPage {
            items: vec![1, 2],
            next: Some("more".into()),
        }),
    );
    let r = p.snapshot(id, t).unwrap().data_revision.unwrap();
    assert_eq!(p.visible(id, r, 1..2, t), Viewport::Shifted);
    let next = p.take_ready(t).unwrap();
    p.complete(
        next,
        Ok(ForwardPage {
            items: vec![3],
            next: Some("more".into()),
        }),
    );
    let s = p.snapshot(id, t).unwrap();
    assert_eq!(s.value.unwrap().items, [1, 2]);
    assert_eq!(s.error.as_deref(), Some(&PageError::InvalidAnchor));
    assert!(p.take_ready(t).is_none());
}

#[test]
fn provisional_head_never_becomes_a_fresh_cache_hit() {
    let t = Instant::now();
    let mut p = feed();
    let id = p.observe("a".into(), None, t);
    let job = p.take_ready(t).unwrap();
    p.refresh(t);
    assert!(!p.complete(
        job,
        Ok(ForwardPage {
            items: vec![1],
            next: None
        })
    ));
    assert_eq!(p.snapshot(id, t).unwrap().value.unwrap().items, [1]);
    let other = p.observe("a".into(), None, t);
    let fresh = p.take_ready(t).unwrap();
    p.complete(
        fresh,
        Ok(ForwardPage {
            items: vec![2],
            next: None,
        }),
    );
    for view in [id, other] {
        assert_eq!(p.snapshot(view, t).unwrap().value.unwrap().items, [2]);
    }
}
