//! Headless trust-pool admission over a real localhost iroh QUIC connection.

use std::{net::Ipv4Addr, num::NonZeroU64, time::Duration};

use ed25519_dalek::SigningKey;
use iroh::{endpoint::presets, Endpoint, EndpointAddr, EndpointId, SecretKey};
use synap_pool::{authenticate, Device, Membership, Pool, Role, ALPN};
use synap_store::{MasterCustody, Volume};
use tempfile::TempDir;

const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);

fn signing(seed: u8) -> SigningKey {
    SigningKey::from_bytes(&[seed; 32])
}

async fn bind_endpoint() -> Endpoint {
    Endpoint::builder(presets::Minimal)
        .clear_ip_transports()
        .bind_addr((Ipv4Addr::LOCALHOST, 0))
        .expect("bind localhost address")
        .alpns(vec![ALPN.to_vec()])
        .bind()
        .await
        .expect("bind local endpoint")
}

fn volume_device_id(dir: &TempDir) -> [u8; 32] {
    let created = Volume::create(&dir.path().join("volume.redb"), MasterCustody::Embedded)
        .expect("create empty temp volume");
    *created.volume.device_id().as_bytes()
}

fn device(signing_key: &SigningKey, endpoint: EndpointId, delivery: [u8; 32]) -> Device {
    Device {
        signing: signing_key.verifying_key(),
        endpoint,
        delivery,
    }
}

/// Runs the symmetric admission exchange on both ends of one connection and
/// keeps both connections alive until both sides have finished.
async fn handshake(
    dialer: &Endpoint,
    listener: &Endpoint,
    dialer_membership: &Membership,
    dialer_key: &SigningKey,
    listener_membership: &Membership,
    listener_key: &SigningKey,
) -> (Result<Membership, String>, Result<Membership, String>) {
    let addr = EndpointAddr::new(listener.id()).with_ip_addr(listener.bound_sockets()[0]);
    tokio::time::timeout(HANDSHAKE_TIMEOUT, async {
        let connect = dialer.connect(addr, ALPN);
        let accept = listener.accept();
        let (dialed, accepted) = tokio::join!(
            async { connect.await.expect("dial local endpoint") },
            async {
                accept
                    .await
                    .expect("listener accepts connections")
                    .await
                    .expect("accept incoming connection")
            },
        );
        tokio::join!(
            async {
                authenticate(&dialed, dialer_membership, dialer_key)
                    .await
                    .map_err(|_| "dialer rejected peer".to_owned())
            },
            async {
                authenticate(&accepted, listener_membership, listener_key)
                    .await
                    .map_err(|_| "listener rejected peer".to_owned())
            },
        )
    })
    .await
    .expect("pool handshake timed out")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn transitive_delegation_admits_iroh_peer_and_rejects_other_pools_or_stale_epochs() {
    let dir_a = tempfile::tempdir().expect("temp volume dir A");
    let dir_b = tempfile::tempdir().expect("temp volume dir B");
    let dir_c = tempfile::tempdir().expect("temp volume dir C");
    let delivery_a = volume_device_id(&dir_a);
    let delivery_b = volume_device_id(&dir_b);
    let delivery_c = volume_device_id(&dir_c);
    assert_ne!(delivery_a, delivery_b);
    assert_ne!(delivery_b, delivery_c);
    assert_ne!(delivery_a, delivery_c);

    let endpoint_a = bind_endpoint().await;
    let endpoint_c = bind_endpoint().await;

    let root = signing(1);
    let alice = signing(2);
    let bob = signing(3);
    let carol = signing(4);

    let device_a = device(&alice, endpoint_a.id(), delivery_a);
    // B only exists as an offline endpoint identity while issuing C.
    let device_b = device(&bob, SecretKey::generate().public(), delivery_b);
    let device_c = device(&carol, endpoint_c.id(), delivery_c);

    let epoch = NonZeroU64::new(1).expect("nonzero epoch");
    let pool = Pool::new(root.verifying_key(), epoch).expect("create pool");
    let membership_a = pool
        .issue(&root, device_a, Role::Introducer)
        .expect("root admits A");
    let membership_b = membership_a
        .delegate(&alice, device_b, Role::Introducer)
        .expect("A delegates B");
    let membership_c = membership_b
        .delegate(&bob, device_c, Role::Replica)
        .expect("B delegates C");

    let (c_view, a_view) = handshake(
        &endpoint_c,
        &endpoint_a,
        &membership_c,
        &carol,
        &membership_a,
        &alice,
    )
    .await;
    let c_view = c_view.expect("C authenticates A");
    let a_view = a_view.expect("A authenticates C through offline B");
    assert_eq!(c_view.device(), device_a);
    assert_eq!(c_view.role(), Role::Introducer);
    assert_eq!(a_view.device(), device_c);
    assert_eq!(a_view.role(), Role::Replica);

    let foreign_root = signing(5);
    let foreign_pool = Pool::new(foreign_root.verifying_key(), epoch).expect("create foreign pool");
    let foreign_a = foreign_pool
        .issue(&foreign_root, device_a, Role::Introducer)
        .expect("foreign root admits A");
    let (c_view, a_view) = handshake(
        &endpoint_c,
        &endpoint_a,
        &membership_c,
        &carol,
        &foreign_a,
        &alice,
    )
    .await;
    assert!(c_view.is_err(), "C must reject a member of another pool");
    assert!(a_view.is_err(), "A pinned to another pool must reject C");

    let newer_epoch = NonZeroU64::new(2).expect("nonzero epoch");
    let newer_pool = Pool::new(root.verifying_key(), newer_epoch).expect("create newer pool");
    let newer_a = newer_pool
        .issue(&root, device_a, Role::Introducer)
        .expect("root admits A at newer epoch");
    let (c_view, a_view) = handshake(
        &endpoint_c,
        &endpoint_a,
        &membership_c,
        &carol,
        &newer_a,
        &alice,
    )
    .await;
    assert!(c_view.is_err(), "stale C must not complete admission");
    assert!(a_view.is_err(), "newer epoch must reject stale C");
}
