// Messages between the page and the worker, as crates/control/src/parcel.rs writes them: JSON, and what is too large for that.
const words = new TextEncoder(), read = new TextDecoder();

export function pack(head, blobs = []) {
  const text = words.encode(JSON.stringify(head));
  const parts = [text, ...blobs];
  const start = 4 + 4 * parts.length;
  const bytes = new Uint8Array(parts.reduce((sum, part) => sum + part.length, start));
  const view = new DataView(bytes.buffer);
  view.setUint32(0, blobs.length, true);
  let at = start;
  parts.forEach((part, index) => {
    view.setUint32(4 + 4 * index, part.length, true);
    bytes.set(part, at);
    at += part.length;
  });
  return bytes;
}

/** The blobs are views into `bytes`. */
export function unpack(bytes) {
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  const count = view.getUint32(0, true) + 1;
  let at = 4 + 4 * count;
  const parts = Array.from({ length: count }, (_, index) => {
    const length = view.getUint32(4 + 4 * index, true);
    at += length;
    return bytes.subarray(at - length, at);
  });
  return { head: JSON.parse(read.decode(parts[0])), blobs: parts.slice(1) };
}
