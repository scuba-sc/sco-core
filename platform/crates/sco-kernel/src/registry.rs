// SPDX-License-Identifier: GPL-3.0-only
use super::*;
use std::mem::{align_of, size_of};

impl State {
    fn binding(&self, id: &str, major: u16, minor: u16, exact: bool) -> KResult<Handle> {
        let versions = self.names.get(id).ok_or(CAPABILITY_MISSING)?;
        if let Some(&h) = versions.get(&major) {
            let p = &self.publications[&h];
            if p.closed {
                return Err(CLOSED);
            }
            if (p.minor == minor || (!exact && p.minor > minor))
                && self.owner(p.owner)?.phase == Phase::Active
            {
                return Ok(h);
            }
        }
        let live = versions.values().any(|h| {
            let p = &self.publications[h];
            !p.closed && self.owners[&p.owner].phase == Phase::Active
        });
        Err(if live {
            VERSION_INCOMPATIBLE
        } else {
            CAPABILITY_MISSING
        })
    }
    fn close_child(p: &mut Publication, r: &mut Resource) {
        debug_assert!(r.life == Life::Live);
        r.life = Life::Closed;
        let key = (r.owner, r.ty);
        if let Some(count) = p.live_counts.get_mut(&key) {
            *count -= 1;
            if *count == 0 {
                p.live_counts.remove(&key);
            }
        }
    }
    fn invalidate_resource(&mut self, h: Handle) {
        if let Some(r) = self.resources.get_mut(&h).filter(|r| r.life == Life::Live) {
            Self::close_child(self.publications.get_mut(&r.publication).unwrap(), r);
            self.pending_disposals += 1;
        }
    }
    pub(super) fn close_lease(&mut self, h: Handle) {
        if let Some(l) = self.leases.get_mut(&h).filter(|l| l.open) {
            l.open = false;
            let p = self.publications.get_mut(&l.publication).unwrap();
            for r in self
                .resources
                .values_mut()
                .filter(|r| r.lease == h && r.life == Life::Live)
            {
                Self::close_child(p, r);
                self.pending_disposals += 1;
            }
        }
        self.reclaim_lease(h);
    }
    fn reclaim_lease(&mut self, h: Handle) {
        if self.leases.get(&h).is_some_and(|l| !l.open && l.pins == 0)
            && !self.resources.values().any(|r| r.lease == h)
        {
            let owner = self.leases.remove(&h).unwrap().owner;
            self.release(owner, h);
        }
    }
    pub(super) fn close_publication(&mut self, h: Handle) {
        self.publications.get_mut(&h).unwrap().closed = true;
        let leases: Vec<_> = self
            .leases
            .iter()
            .filter(|(_, l)| l.publication == h)
            .map(|(&l, _)| l)
            .collect();
        for l in leases {
            self.close_lease(l);
        }
    }
    pub(super) fn remove_publication(&mut self, h: Handle) -> KResult<()> {
        let p = self.publications.get(&h).ok_or(RETIRED)?;
        if !p.closed
            || p.pins != 0
            || self.leases.values().any(|l| l.publication == h)
            || self.resources.values().any(|r| r.publication == h)
        {
            return Err(BUSY);
        }
        let p = self.publications.remove(&h).unwrap();
        let versions = self.names.get_mut(p.contract.id).unwrap();
        versions.remove(&p.contract.major);
        if versions.is_empty() {
            self.names.remove(p.contract.id);
        }
        self.release(p.owner, h);
        Ok(())
    }
}

impl Kernel {
    /// Confirm the exact selected version is live without entering the provider.
    pub fn check_binding(&self, id: &str, major: u16, minor: u16) -> KResult<(u16, u16)> {
        let s = self.state();
        let h = s.binding(id, major, minor, true)?;
        let p = &s.publications[&h];
        Ok((p.contract.major, p.minor))
    }
    pub(super) fn acquire(
        &self,
        owner: Handle,
        id: &str,
        major: u16,
        min_minor: u16,
    ) -> KResult<(Handle, u16)> {
        let mut s = self.state();
        s.registerable(owner)?;
        if major == 0 || !valid_id(id) {
            return Err(BAD_ARGUMENT);
        }
        let publication = s.binding(id, major, min_minor, false)?;
        if !s.owner(owner)?.grants.contains(id) {
            return Err(PERMISSION_DENIED);
        }
        let minor = s.publications[&publication].minor;
        let h = s.allocate(owner, handles::LEASE)?;
        s.leases.insert(
            h,
            Lease {
                owner,
                publication,
                open: true,
                pins: 0,
            },
        );
        Ok((h, minor))
    }
    pub(super) fn release_lease(&self, owner: Handle, h: Handle) -> KResult<()> {
        let mut s = self.state();
        s.owner(owner)?;
        if !s.leases.get(&h).is_some_and(|l| l.owner == owner && l.open) {
            return Err(RETIRED);
        }
        s.reducible(owner)?;
        s.close_lease(h);
        let reap = s.pending_disposals != 0;
        drop(s);
        if reap && context::on_host(self) && !context::provider_frame() {
            self.dispose_ready();
        }
        Ok(())
    }
    pub(super) unsafe fn publish(&self, owner: Handle, d: &abi::ProviderDesc) -> KResult<Handle> {
        let id = unsafe { ffi::text(&d.id, 127) }?;
        if !valid_id(id) || d.major == 0 {
            return Err(BAD_ARGUMENT);
        }
        let mut s = self.state();
        s.registerable(owner)?;
        self.host()?;
        if !s
            .owner(owner)?
            .provides
            .iter()
            .any(|(n, m)| n == id && *m == d.major)
        {
            return Err(PERMISSION_DENIED);
        }
        if s.names.get(id).is_some_and(|v| v.contains_key(&d.major)) {
            return Err(BUSY);
        }
        let contract = *s
            .contracts
            .get(id)
            .and_then(|v| v.get(&d.major))
            .ok_or(VERSION_INCOMPATIBLE)?;
        if d.minor > contract.minor {
            return Err(VERSION_INCOMPATIBLE);
        }
        let count = contract
            .methods
            .iter()
            .take_while(|m| m.since_minor <= d.minor)
            .count();
        let stride = d.method_stride as usize;
        if count == 0
            || count != d.method_count as usize
            || !(size_of::<abi::ProviderMethod>()..=4096).contains(&stride)
            || !stride.is_multiple_of(align_of::<abi::ProviderMethod>())
            || d.methods.is_null()
            || !d.methods.is_aligned()
        {
            return Err(BAD_ARGUMENT);
        }
        for (i, expected) in contract.methods[..count].iter().enumerate() {
            let raw = unsafe { d.methods.byte_add(i * stride) };
            let m = unsafe { ffi::input(raw) }?;
            if m.size as usize > stride
                || m.context != expected.context
                || m.since_minor != expected.since_minor
                || m.reserved != 0
                || m.request_min_size != expected.request_min_size
                || m.response_min_size != expected.response_min_size
            {
                return Err(BAD_ARGUMENT);
            }
        }
        let target = Target {
            invoke: d.invoke.ok_or(BAD_ARGUMENT)?,
            dispose: d.drop_resource,
            ctx: d.ctx,
        };
        let h = s.allocate(owner, handles::PUBLICATION)?;
        s.publications.insert(
            h,
            Publication {
                owner,
                contract,
                minor: d.minor,
                target,
                closed: false,
                pins: 0,
                live_counts: HashMap::new(),
            },
        );
        s.names.entry(contract.id).or_default().insert(d.major, h);
        Ok(h)
    }
    pub(super) fn withdraw(&self, owner: Handle, h: Handle) -> KResult<()> {
        let mut s = self.state();
        s.owner(owner)?;
        if s.publications.get(&h).is_none_or(|p| p.owner != owner) {
            return Err(RETIRED);
        }
        s.reducible(owner)?;
        if s.owner(owner)?.phase == Phase::Initialising {
            return Err(CLOSED);
        }
        self.host()?;
        s.close_publication(h);
        drop(s);
        if !context::provider_frame() {
            self.dispose_ready();
        }
        self.state().remove_publication(h)
    }
    /// This is the only path that enters a provider's synchronous invoke function. Each captured
    /// pointer is pinned by the same critical section that decided the route was still open.
    pub(super) unsafe fn dispatch(
        &self,
        owner: Handle,
        lease: Handle,
        ordinal: u32,
        request: *const c_void,
        response: *mut c_void,
    ) -> Result<(), ffi::Issue> {
        let mut s = self.state();
        let o = s.owner(owner)?;
        let l = *s
            .leases
            .get(&lease)
            .filter(|l| l.owner == owner && l.open)
            .ok_or(RETIRED)?;
        let p = s
            .publications
            .get(&l.publication)
            .filter(|p| !p.closed)
            .ok_or(RETIRED)?;
        let id = p.contract.id;
        let error = |code| ffi::Issue::new(code, format!("{id} ordinal {ordinal}"));
        if s.dispatch_closed
            || !matches!(o.phase, Phase::Activating | Phase::Active)
            || context::disposing()
            || (s.stopping
                && (o.phase != Phase::Active || !context::in_stopping_notification(self, owner)))
        {
            return Err(error(CLOSED));
        }
        let method = p.contract.methods.get(ordinal as usize);
        if s.stopping && !method.is_some_and(|m| m.stopping_safe) {
            return Err(error(CLOSED));
        }
        let method = method.ok_or_else(|| error(BAD_ARGUMENT))?;
        if method.since_minor > p.minor {
            return Err(error(VERSION_INCOMPATIBLE));
        }
        if method.context == CONTEXT_HOST && !context::on_host(self) {
            return Err(error(WRONG_CONTEXT));
        }
        // Taking away the interface grant atomically closes every one of its leases. On
        // the common unrestricted path the live lease is sufficient; no string lookup.
        if !o.denied_methods.is_empty() && o.denied_methods.contains(&(id, ordinal)) {
            return Err(error(PERMISSION_DENIED));
        }
        if context::provider_frame() {
            return Err(error(BUSY));
        }
        for (ptr, extent) in [
            (request, method.request_min_size),
            (response.cast_const(), method.response_min_size),
        ] {
            if extent == 0 {
                if !ptr.is_null() {
                    return Err(error(BAD_ARGUMENT));
                }
            } else if !unsafe { abi::has_prefix(ptr, extent, align_of::<u32>()) } {
                return Err(error(BAD_ARGUMENT));
            }
        }
        let provider = p.owner;
        let target = p.target;
        s.publications.get_mut(&l.publication).unwrap().pins += 1;
        s.leases.get_mut(&lease).unwrap().pins += 1;
        s.pin(provider);
        s.pin(owner);
        drop(s);
        let route = context::Route {
            lease,
            publication: l.publication,
            consumer: owner,
        };
        let (raw, frame) = context::scoped(
            self,
            provider,
            context::Callout::Provider(route),
            || unsafe { (target.invoke)(provider, target.ctx, owner, ordinal, request, response) },
        );
        let code = if method.results.contains(&raw) {
            raw
        } else {
            EXTENSION_FAILED
        };
        let mut s = self.state();
        for (i, &h) in frame.pinned.iter().take_while(|&&h| h != 0).enumerate() {
            s.resources.get_mut(&h).unwrap().pins -= 1;
            if code != OK && frame.created_mask & (1 << i) != 0 {
                s.invalidate_resource(h);
            }
        }
        let p = s.publications.get_mut(&l.publication).unwrap();
        p.pins -= 1;
        let lease_slot = s.leases.get_mut(&lease).unwrap();
        lease_slot.pins -= 1;
        if !lease_slot.open {
            s.reclaim_lease(lease);
        }
        s.unpin(provider);
        s.unpin(owner);
        if code == EXTENSION_FAILED {
            let message = frame
                .detail
                .as_deref()
                .map(str::to_owned)
                .unwrap_or_else(|| format!("{id} ordinal {ordinal}: provider returned {raw}"));
            s.faults.entry(provider).or_insert_with(|| Fault {
                stage: format!("{id}:{ordinal}"),
                message,
            });
            s.seal(provider);
        }
        let reap = s.pending_disposals != 0;
        drop(s);
        if reap && context::on_host(self) {
            self.dispose_ready();
        }
        if code == OK {
            Ok(())
        } else {
            Err(ffi::Issue::new(
                code,
                frame
                    .detail
                    .unwrap_or_else(|| format!("{id} ordinal {ordinal}: result {raw}")),
            ))
        }
    }
    pub(super) fn resource_create(&self, owner: Handle, ty: u32, cookie: u64) -> KResult<Handle> {
        context::with_provider(owner, |frame, route| {
            let mut s = self.state();
            let p = s
                .publications
                .get(&route.publication)
                .filter(|p| !p.closed)
                .ok_or(RETIRED)?;
            if !s.leases.get(&route.lease).is_some_and(|l| l.open)
                || matches!(
                    s.owner(route.consumer)?.phase,
                    Phase::Closing | Phase::Retiring
                )
            {
                return Err(RETIRED);
            }
            if s.stopping {
                return Err(CLOSED);
            }
            if ty == 0 || p.target.dispose.is_none() {
                return Err(BAD_ARGUMENT);
            }
            let slot = frame
                .pinned
                .iter()
                .position(|&h| h == 0)
                .ok_or(LIMIT_EXCEEDED)?;
            let quota = p
                .contract
                .resource_limits
                .iter()
                .find(|&&(kind, _)| kind == ty);
            let key = (route.consumer, ty);
            if quota
                .is_some_and(|&(_, limit)| p.live_counts.get(&key).copied().unwrap_or(0) >= limit)
            {
                return Err(LIMIT_EXCEEDED);
            }
            let h = s.allocate(route.consumer, handles::RESOURCE)?;
            if quota.is_some() {
                *s.publications
                    .get_mut(&route.publication)
                    .unwrap()
                    .live_counts
                    .entry(key)
                    .or_default() += 1;
            }
            s.resources.insert(
                h,
                Resource {
                    owner: route.consumer,
                    lease: route.lease,
                    publication: route.publication,
                    ty,
                    cookie,
                    life: Life::Live,
                    pins: 1,
                },
            );
            frame.pinned[slot] = h;
            frame.created_mask |= 1 << slot;
            Ok(h)
        })
    }
    pub(super) fn resource_access(
        &self,
        owner: Handle,
        ty: u32,
        h: Handle,
        close: bool,
    ) -> KResult<u64> {
        context::with_provider(owner, |frame, route| {
            let mut s = self.state();
            let r = s
                .resources
                .get_mut(&h)
                .filter(|r| {
                    r.life == Life::Live
                        && r.owner == route.consumer
                        && r.lease == route.lease
                        && r.publication == route.publication
                        && r.ty == ty
                })
                .ok_or(RETIRED)?;
            let cookie = r.cookie;
            if close {
                s.invalidate_resource(h);
            } else if !frame.pinned.contains(&h) {
                *frame
                    .pinned
                    .iter_mut()
                    .find(|p| **p == 0)
                    .ok_or(LIMIT_EXCEEDED)? = h;
                r.pins += 1;
            }
            Ok(cookie)
        })
    }
    /// Reap eligible retired cookies once, without holding a registry lock. A failed disposer
    /// leaves a retained obligation. It is never retried, even on a later retirement attempt.
    pub fn reap(&self) -> KResult<()> {
        self.host()?;
        if context::provider_frame() || context::disposing() {
            return Err(BUSY);
        }
        if self.dispose_ready() {
            Err(EXTENSION_FAILED)
        } else {
            Ok(())
        }
    }
    /// A cleanup failure belongs to the disposer, never to an unrelated synchronous call
    /// whose return path happened to find work for the host reaper.
    fn dispose_ready(&self) -> bool {
        let mut failed = false;
        loop {
            let mut s = self.state();
            if s.pending_disposals == 0 {
                return failed;
            }
            let Some((&h, r)) = s
                .resources
                .iter_mut()
                .find(|(_, r)| r.life == Life::Closed && r.pins == 0)
            else {
                return failed;
            };
            r.life = Life::Disposing;
            let (consumer, publication, lease, ty, cookie) =
                (r.owner, r.publication, r.lease, r.ty, r.cookie);
            let p = &s.publications[&publication];
            let (provider, target) = (p.owner, p.target);
            s.pin(consumer);
            s.pin(provider);
            drop(s);
            let (result, frame) =
                context::scoped(self, provider, context::Callout::Disposer, || unsafe {
                    (target.dispose.unwrap())(provider, target.ctx, consumer, ty, cookie)
                });
            let mut s = self.state();
            s.unpin(provider);
            s.unpin(consumer);
            s.pending_disposals -= 1;
            if result == OK {
                s.resources.remove(&h);
                s.release(consumer, h);
                *s.disposed.entry(consumer).or_default() += 1;
                s.reclaim_lease(lease);
            } else {
                s.resources.get_mut(&h).unwrap().life = Life::Retained;
                let message = frame
                    .detail
                    .unwrap_or_else(|| format!("disposer returned {result}; backing retained"));
                let id = s.owners[&provider].id.clone();
                s.reports.push(Report {
                    owner: provider,
                    id,
                    kind: abi::REPORT_ERROR,
                    text: format!("dispose: {message}"),
                });
                s.faults.entry(provider).or_insert(Fault {
                    stage: "dispose".into(),
                    message,
                });
                s.seal(provider);
                // The private state of this provider is now uncertain, including other
                // closed cookies on its other publications. Do not enter any more of its
                // disposers; continue only independent providers' queued cleanup.
                let state = &mut *s;
                let mut retained = 0;
                for r in state.resources.values_mut() {
                    if r.life == Life::Closed
                        && state.publications[&r.publication].owner == provider
                    {
                        r.life = Life::Retained;
                        retained += 1;
                    }
                }
                state.pending_disposals -= retained;
                failed = true;
            }
        }
    }
}
