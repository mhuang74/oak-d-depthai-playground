use std::ffi::CString;

use autocxx::c_int;

use depthai_sys::depthai;

use crate::error::{DepthaiError, Result, clear_error_flag, take_error_if_any};
use crate::output::Input;

/// Safe wrapper around `dai::node::SPIOut`.
///
/// Construct from a registered node with [`SPIOutNode::new`] after
/// `pipeline.create_node("dai::node::SPIOut")`.
#[crate::native_node_wrapper(
    native = "dai::node::SPIOut"
)]
pub struct SPIOutNode {
    node: crate::pipeline::Node,
}

impl SPIOutNode {
    /// Wrap a node created via `pipeline.create_node("dai::node::SPIOut")`.
    pub fn new(node: crate::pipeline::Node) -> Self {
        Self { node }
    }

    /// SPIs send on the stream name (`dai::node::SPIOut::setStreamName`).
    pub fn set_stream_name(&self, name: &str) -> Result<()> {
        let name = CString::new(name)
            .map_err(|_| DepthaiError::new("SPIOut stream name contains a NUL byte"))?;
        clear_error_flag();
        unsafe { depthai::dai_spi_out_set_stream_name(self.node.handle(), name.as_ptr()) };
        if let Some(err) = take_error_if_any("failed to set SPIOut stream name") {
            Err(err)
        } else {
            Ok(())
        }
    }

    /// Select the SPI bus (`dai::node::SPIOut::setBusId`).
    pub fn set_bus_id(&self, bus_id: i32) -> Result<()> {
        clear_error_flag();
        unsafe { depthai::dai_spi_out_set_bus_id(self.node.handle(), c_int(bus_id)) };
        if let Some(err) = take_error_if_any("failed to set SPIOut bus id") {
            Err(err)
        } else {
            Ok(())
        }
    }

    /// The node's input port, named `"in"` in DepthAI.
    pub fn input(&self) -> Result<Input> {
        self.as_node().input("in")
    }
}
