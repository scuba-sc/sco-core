// SPDX-License-Identifier: GPL-3.0-only
use std::ptr;

use sco_abi::{Bytes, ReportFn, REPORT_INFO};
use sco_contracts::{Contract, Handle, Method, BAD_ARGUMENT, CONTEXT_HOST, LIMIT_EXCEEDED, OK};
use sco_kernel::Kernel;
use wasmtime::component::{Component, HasSelf, Linker};
use wasmtime::{Error, Result, Store};

use crate::{arm, lease::Lease, ComponentEngine, Route, State};

wasmtime::component::bindgen!({
    path: "../../examples/hello-wasm/wit",
    world: "sco:plugin/plugin@1.0.0",
    with: { "game:inventory/read@2.0.0": crate::game::inventory::read },
    imports: { default: trappable },
});

/// Host-only dispatch record for the Wasm output bridge, not a native SDK projection.
#[repr(C)]
pub struct EmitLine {
    pub size: u32,
    pub reserved: u32,
    pub line: Bytes,
}

pub static OUTPUT: Contract = Contract {
    id: "sco.plugin.output",
    major: 1,
    minor: 0,
    methods: &[Method {
        id: "emit",
        context: CONTEXT_HOST,
        stopping_safe: false,
        since_minor: 0,
        request_min_size: size_of::<EmitLine>() as u32,
        response_min_size: 0,
        results: &[OK, BAD_ARGUMENT],
    }],
    resource_limits: &[],
};

pub(super) struct Output {
    lease: Lease,
    report: ReportFn,
    lines: u8,
}

impl sco::plugin::output::Host for State {
    fn emit(&mut self, line: String) -> Result<Result<(), u32>> {
        let output = self
            .output
            .as_mut()
            .expect("linked output has an admitted lease");
        if output.lines == 16 {
            return Ok(Err(LIMIT_EXCEEDED));
        }
        let req = EmitLine {
            size: size_of::<EmitLine>() as u32,
            reserved: 0,
            line: Bytes::new(line.as_bytes()),
        };
        // SAFETY: the record and its bounded borrowed line outlive this synchronous call.
        let code = unsafe {
            output
                .lease
                .call(0, (&raw const req).cast(), ptr::null_mut())
        };
        if code != OK {
            return Ok(Err(code));
        }
        // The provider frame has returned and the kernel restored the consumer callback.
        // Reporting inside the provider frame would use someone else's owner token.
        // SAFETY: this owner came from the authenticated lease, and line remains borrowed.
        let code = unsafe { (output.report)(output.lease.owner(), REPORT_INFO, &req.line) };
        if code != OK {
            return Ok(Err(code));
        }
        output.lines += 1;
        Ok(Ok(()))
    }
}

pub struct PreparedPlugin {
    linked: PluginPre<State>,
    engine: ComponentEngine,
}

impl ComponentEngine {
    /// Compile the host-recognized plugin world; linking supplies no ambient WASI capability.
    pub fn prepare_plugin(&self, bytes: &[u8]) -> Result<PreparedPlugin> {
        let component = Component::from_binary(&self.0.engine, bytes)?;
        let mut linker = Linker::new(&self.0.engine);
        Plugin::add_to_linker::<_, HasSelf<_>>(&mut linker, |data| data)?;
        let linked = PluginPre::new(linker.instantiate_pre(&component)?)?;
        Ok(PreparedPlugin {
            linked,
            engine: self.clone(),
        })
    }
}

impl PreparedPlugin {
    /// Authenticate both static imports before instantiation can execute guest code.
    pub fn instantiate(&self, kernel: &Kernel, owner: Handle) -> Result<PluginInstance> {
        let output = Output {
            lease: Lease::acquire(kernel, owner, &OUTPUT).map_err(Error::new)?,
            report: kernel.host_table().report.expect("complete base table"),
            lines: 0,
        };
        let route = Route::acquire(kernel, owner).map_err(Error::new)?;
        let mut store = self.engine.store(route, Some(output))?;
        let guest = self.linked.instantiate(&mut store)?;
        Ok(PluginInstance {
            guest,
            store,
            _engine: self.engine.clone(),
        })
    }
}

/// The runtime closes the owner and sweeps its checked resources before dropping this store.
/// No guest export is required for teardown, even after a trap.
pub struct PluginInstance {
    guest: Plugin,
    store: Store<State>,
    _engine: ComponentEngine,
}

impl PluginInstance {
    pub fn activate(&mut self, settings: &[(String, String)]) -> Result<Result<(), u32>> {
        arm(&mut self.store)?;
        self.guest.call_activate(&mut self.store, settings)
    }

    pub fn ready(&mut self) -> Result<Result<(), u32>> {
        arm(&mut self.store)?;
        self.guest.call_ready(&mut self.store)
    }
}
