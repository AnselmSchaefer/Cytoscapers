// Batched JavaScript facade for the portable core-Wasm Cytoscapers host (M7).
//
// Queues view/camera mutations on the JS side and flushes them in ONE
// JS -> Wasm boundary crossing (`apply_command_batch`), avoiding per-call
// FFI churn for JavaScript consumers. Also wraps zero-dependency CSV edge-list
// import (`load_edge_list_csv`).

const enc = new TextEncoder();

export class CytoscapersFacade {
  constructor(wasm) {
    this.wasm = wasm;
    this.queue = [];
    this.wasmBoundaryCalls = 0;
    this.flushedCommands = 0;
  }

  pan(viewId, dxCss, dyCss) {
    this.queue.push(`pan ${viewId} ${dxCss} ${dyCss}`);
    return this;
  }

  zoom(viewId, pxCss, pyCss, deltaY) {
    this.queue.push(`zoom ${viewId} ${pxCss} ${pyCss} ${deltaY}`);
    return this;
  }

  fit(viewId) {
    this.queue.push(`fit ${viewId}`);
    return this;
  }

  pendingCount() {
    return this.queue.length;
  }

  flush() {
    if (this.queue.length === 0) return 0;
    const payload = this.queue.join("\n");
    this.queue.length = 0;
    const bytes = enc.encode(payload);
    const ptr = this.wasm.alloc(bytes.length);
    new Uint8Array(this.wasm.memory.buffer, ptr, bytes.length).set(bytes);
    const applied = this.wasm.apply_command_batch(ptr, bytes.length);
    this.wasm.dealloc(ptr, bytes.length);
    this.wasmBoundaryCalls += 1;
    if (applied < 0) {
      throw new Error(`apply_command_batch failed with code ${applied}`);
    }
    this.flushedCommands += applied;
    return applied;
  }

  loadEdgeListCsv(csvText) {
    const bytes = enc.encode(csvText);
    const ptr = this.wasm.alloc(bytes.length);
    new Uint8Array(this.wasm.memory.buffer, ptr, bytes.length).set(bytes);
    const ok = this.wasm.load_edge_list_csv(ptr, bytes.length);
    this.wasm.dealloc(ptr, bytes.length);
    if (!ok) {
      throw new Error("load_edge_list_csv failed");
    }
    return {
      nodes: this.wasm.node_count(),
      edges: this.wasm.edge_count(),
    };
  }
}
