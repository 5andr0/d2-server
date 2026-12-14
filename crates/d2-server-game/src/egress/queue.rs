//! Each client appends packets at the tail and dispatches from the head. Sent nodes return to a
//! free list. The arena retains detached nodes so failed sends can leave them allocated but
//! unreachable.

use std::{collections::VecDeque, sync::mpsc::Sender};

use d2_gs::{d2gs_messages::ServerMessage, movement::ServerMotion};

/// Maximum payload before an append starts a new node.
pub const NODE_BYTES: usize = 0x200;

#[derive(Clone)]
struct Node {
    size: usize,
    bytes: [u8; NODE_BYTES],
    load_complete: bool,
    pong: bool,
    next: Option<usize>,
}

impl Node {
    fn zeroed() -> Self {
        Self {
            size: 0,
            bytes: [0; NODE_BYTES],
            load_complete: false,
            pong: false,
            next: None,
        }
    }
}

/// Handle of one popped node, returned by [`PacketQueue::pop_dispatch`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NodeId(usize);

/// Only batches awaiting a writer acknowledgement need an entry, in append order.
#[derive(Default)]
struct PendingReceipts {
    batches: Option<Box<VecDeque<(NodeId, Sender<()>)>>>,
}

impl Clone for PendingReceipts {
    fn clone(&self) -> Self {
        // A copy of the queue cannot acknowledge the original connection's writes.
        Self::default()
    }
}

#[derive(Clone, Default)]
pub struct PacketQueue {
    nodes: Vec<Node>,
    receipts: PendingReceipts,
    /// Tail for packet appends.
    tail: Option<usize>,
    /// Head for dispatch.
    head: Option<usize>,
    /// First reusable node.
    empty: Option<usize>,
    /// Consecutive failed sends.
    pub packets_in_list: u32,
}

impl PacketQueue {
    pub fn new() -> Self {
        Self::default()
    }

    /// Append to the tail. Reuse a free node or allocate one if the tail is missing or the
    /// packet would push its size past 0x200.
    pub fn queue(&mut self, bytes: &[u8]) {
        self.append(bytes);
    }

    /// Mark the carrying node from the message type before packet boundaries are lost.
    pub(crate) fn queue_message(&mut self, message: &ServerMessage) {
        let node = self.append(&message.encode());
        if matches!(message, ServerMessage::Motion(ServerMotion::Pong { .. })) {
            node.pong = true;
        }
    }

    /// Only the scripted clock asks. Follow dispatch links so a restored head counts
    /// even without a tail, while detached successors and orphaned heads do not.
    pub(crate) fn pong_pending(&self) -> bool {
        std::iter::successors(self.head, |&i| self.nodes[i].next).any(|i| self.nodes[i].pong)
    }

    /// Mark the node selected by the append, including when the command rolls onto a new node.
    pub(super) fn queue_load_complete(&mut self, bytes: &[u8]) {
        self.append(bytes).load_complete = true;
    }

    /// Called immediately after appending the last command of a nonempty batch.
    pub(crate) fn mark_batch_end(&mut self, receipt: Sender<()>) {
        if let Some(tail) = self.tail {
            let pending = self.receipts.batches.get_or_insert_default();
            pending.push_back((NodeId(tail), receipt));
        }
    }

    fn append(&mut self, bytes: &[u8]) -> &mut Node {
        let mut offset = 0;
        let mut node = self.tail;
        if let Some(tail) = node {
            offset = self.nodes[tail].size;
        }
        if offset + bytes.len() > NODE_BYTES || node.is_none() {
            offset = 0;
            let fresh = match self.empty {
                Some(free) => {
                    self.empty = self.nodes[free].next;
                    free
                }
                None => {
                    self.nodes.push(Node::zeroed());
                    self.nodes.len() - 1
                }
            };
            self.nodes[fresh] = Node::zeroed();
            self.put_in_queue_list(fresh);
            node = Some(fresh);
        }
        let node = &mut self.nodes[node.expect("node selected above")];
        node.bytes[offset..offset + bytes.len()].copy_from_slice(bytes);
        node.size += bytes.len();
        node
    }

    /// Link a node at the tail, setting the head too if the tail was absent.
    fn put_in_queue_list(&mut self, node: usize) {
        self.nodes[node].next = None;
        match self.tail {
            None => {
                // A failed singleton can still be the head despite the absent tail.
                if self.head.is_some() {
                    self.receipts.batches = None;
                }
                self.head = Some(node);
            }
            Some(tail) => self.nodes[tail].next = Some(node),
        }
        self.tail = Some(node);
    }

    /// Pop the head. Clear both ends when they coincide.
    pub fn pop_dispatch(&mut self) -> Option<NodeId> {
        let head = self.head;
        if self.tail == head {
            self.tail = None;
            self.head = None;
        }
        if let Some(node) = head {
            self.head = self.nodes[node].next;
        }
        head.map(NodeId)
    }

    /// Restore a failed node as the head. If a head remained after the pop, the failed node
    /// also becomes the tail and detaches the rest of the chain. If the pop emptied the queue,
    /// the tail stays absent and the next append orphans the failed node.
    pub fn restore_failed(&mut self, node: NodeId) {
        self.nodes[node.0].next = None;
        if self.head.is_some() {
            self.tail = Some(node.0);
            if let Some(pending) = &mut self.receipts.batches {
                pending.retain(|(end, _)| *end == node);
            }
        }
        self.head = Some(node.0);
    }

    /// Take all batches ending on this head before recycling or discarding it.
    pub(super) fn finish_batches(&mut self, node: NodeId, mut finish: impl FnMut(Sender<()>)) {
        let Some(pending) = &mut self.receipts.batches else { return };
        while pending.front().is_some_and(|(end, _)| *end == node) {
            finish(pending.pop_front().unwrap().1);
        }
    }

    /// Clear the sent node's size and push it onto the free list.
    pub fn release(&mut self, node: NodeId) {
        self.release_with(node, drop);
    }

    pub(super) fn release_with(&mut self, node: NodeId, finish: impl FnMut(Sender<()>)) {
        self.finish_batches(node, finish);
        self.nodes[node.0].size = 0;
        self.nodes[node.0].next = self.empty;
        self.empty = Some(node.0);
    }

    pub fn node_bytes(&self, node: NodeId) -> &[u8] {
        let size = self.nodes[node.0].size.min(NODE_BYTES);
        &self.nodes[node.0].bytes[..size]
    }

    /// Counted size, which can exceed the bytes written after a 0x16 append.
    pub fn node_size(&self, node: NodeId) -> usize {
        self.nodes[node.0].size
    }

    pub(super) fn node_has_load_complete(&self, node: NodeId) -> bool {
        self.nodes[node.0].load_complete
    }

    pub fn has_dispatch_head(&self) -> bool {
        self.head.is_some()
    }

    /// Counted size of the dispatch head.
    pub fn head_size(&self) -> Option<usize> {
        self.head.map(|node| self.nodes[node].size)
    }

    /// Append `written` at the head's current size and advance by `counted`. Nearby position
    /// packets count more bytes than they write.
    pub(crate) fn write_into_head(&mut self, written: &[u8], counted: usize) -> bool {
        let Some(head) = self.head else { return false };
        let offset = self.nodes[head].size;
        let end = (offset + written.len()).min(NODE_BYTES);
        self.nodes[head].bytes[offset..end].copy_from_slice(&written[..end - offset]);
        self.nodes[head].size += counted;
        true
    }

    /// Reachable nodes in dispatch order, each limited to its counted size or 512 bytes.
    pub fn chain(&self) -> Vec<Vec<u8>> {
        let mut out = Vec::new();
        let mut cursor = self.head;
        while let Some(node) = cursor {
            out.push(self.node_bytes(NodeId(node)).to_vec());
            cursor = self.nodes[node].next;
            if out.len() > self.nodes.len() {
                break;
            }
        }
        out
    }

    /// Allocated nodes, including free and orphaned ones.
    pub fn allocated(&self) -> usize {
        self.nodes.len()
    }

    pub fn free_nodes(&self) -> usize {
        let mut count = 0;
        let mut cursor = self.empty;
        while let Some(node) = cursor {
            count += 1;
            cursor = self.nodes[node].next;
        }
        count
    }
}
