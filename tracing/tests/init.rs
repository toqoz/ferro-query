#[test]
fn initialization_preserves_an_existing_subscriber() {
    tracing::subscriber::set_global_default(tracing::subscriber::NoSubscriber::default()).unwrap();
    assert!(whit_tracing::init().is_err());
}
