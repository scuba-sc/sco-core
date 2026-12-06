// SPDX-License-Identifier: GPL-3.0-only
//! Link the independently authored provider to the actual kernel without a runtime facade.

#[path = "../../../qualification/provider-api/provider/src/lib.rs"]
mod external;

use std::mem::size_of;
use std::ptr::{self, null};
use std::sync::Arc;

use external::{ExternalProvider, Reply, INTERFACE, READ};
use sco_abi::{Bytes, InterfaceRequest, LeaseInfo};
use sco_kernel::Kernel;
use sco_provider_api::{BuiltinProvider, ProviderHost, PROVIDER_API_REVISION};

#[test]
fn real_registry_checks_external_provider_and_retires_its_cookie() {
    let k = Kernel::new();
    let mut provider = ExternalProvider::new(PROVIDER_API_REVISION);
    let host = k.host_table();
    let acquire = host.interface_acquire.unwrap();
    let call = host.interface_call.unwrap();
    let release = host.interface_release.unwrap();
    let publish = host.interface_publish.unwrap();
    assert_eq!(host.size, 120);

    k.turn(|| {
        k.register_contract(provider.contract()).unwrap();
        let p = k
            .create_owner(provider.id(), &[], &[(INTERFACE, 1)])
            .unwrap();
        let c = k
            .create_owner("external-consumer", &[INTERFACE], &[])
            .unwrap();
        let stranger = k.create_owner("other-consumer", &[], &[]).unwrap();
        for owner in [p, c, stranger] {
            k.begin_activation(owner).unwrap();
        }
        let provider_host = ProviderHost::new(host, Arc::new(k.provider_owner_lookup(p)));
        assert_eq!(provider_host.consumer_id(c), None);
        let desc = provider.descriptor(&provider_host);
        let mut publication = 0;
        let result = k.invoke_callback(p, || unsafe { publish(p, &desc, &mut publication) });
        assert_eq!(result.code, 0);
        assert_ne!(publication, 0);
        k.commit(c).unwrap();
        k.commit(stranger).unwrap();

        let mut request = InterfaceRequest {
            size: size_of::<InterfaceRequest>() as u32,
            major: 1,
            min_minor: 0,
            id: Bytes::new(INTERFACE.as_bytes()),
        };
        let mut lease = LeaseInfo {
            size: size_of::<LeaseInfo>() as u32,
            major: 0,
            minor: 0,
            lease: 99,
        };
        assert_eq!(unsafe { acquire(c, &request, &mut lease) }, 1);
        assert_eq!(lease.lease, 99);
        k.commit(p).unwrap();
        request.min_minor = 1;
        assert_eq!(unsafe { acquire(c, &request, &mut lease) }, 2);
        request.min_minor = 0;
        assert_eq!(unsafe { acquire(stranger, &request, &mut lease) }, 7);
        assert_eq!(lease.lease, 99);
        assert_eq!(unsafe { acquire(c, &request, &mut lease) }, 0);
        assert_eq!((lease.major, lease.minor), (1, 0));
        let invoke = |owner, ordinal, reply: &mut Reply| unsafe {
            call(
                owner,
                lease.lease,
                ordinal,
                null(),
                ptr::from_mut(reply).cast(),
            )
        };
        let mut reply = Reply {
            size: 4,
            value: 900,
            resource: 0,
        };
        assert_eq!(invoke(c, READ, &mut reply), 5);
        reply.size = 16;
        assert_eq!(invoke(stranger, READ, &mut reply), 3);
        assert_eq!(invoke(c, 1, &mut reply), 5);
        std::thread::scope(|scope| {
            assert_eq!(
                scope.spawn(|| invoke(c, READ, &mut reply)).join().unwrap(),
                8
            );
        });
        assert_eq!((reply.value, reply.resource), (900, 0));
        assert_eq!(invoke(c, READ, &mut reply), 0);
        assert_eq!(reply.value, 734);
        assert_ne!(reply.resource, 0);
        let mut refused = Reply {
            size: 16,
            value: 900,
            resource: 0,
        };
        assert_eq!(invoke(c, READ, &mut refused), 10);
        assert_eq!((refused.value, refused.resource), (900, 0));

        assert_eq!(unsafe { release(c, lease.lease) }, 0);
        assert_eq!(unsafe { release(c, lease.lease) }, 3);
        assert_eq!(invoke(c, READ, &mut refused), 3);
        assert_eq!(k.disposed_resources(c), 1);
        for owner in [c, stranger, p] {
            k.begin_shutdown(owner).unwrap();
            k.begin_retire(owner).unwrap();
            k.finish_retire(owner).unwrap();
        }
        assert_eq!(provider_host.consumer_id(c), None);
    })
    .unwrap();
    assert_eq!(provider.counts(), (1, 2, 1));
}
