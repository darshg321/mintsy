// Keeps files in the browser's own database, so that projects are there again the next time. Nothing leaves this computer.
// Files are kept in pieces, as the program has them (crates/host/src/memory.rs): one written sector of a flash chip is one piece.
import { pack, unpack } from "./parcel.js";

const done = request => new Promise((resolve, reject) => {
  request.onsuccess = () => resolve(request.result);
  request.onerror = () => reject(request.error);
});
const finished = change => new Promise((resolve, reject) => {
  change.oncomplete = resolve;
  change.onerror = change.onabort = () => reject(change.error);
});
const pieces_of = path => IDBKeyRange.bound([path, 0], [path, Infinity]);

export class Store {
  /** Throws where the browser keeps nothing, as in some private windows. */
  static async open(name = "boardsim") {
    const asked = indexedDB.open(name, 1);
    asked.onupgradeneeded = () => {
      asked.result.createObjectStore("files"); // by path
      asked.result.createObjectStore("pieces"); // by path and number
    };
    return new Store(await done(asked));
  }
  constructor(base) {
    this.base = base;
  }

  /** Every file as a message for the program. */
  async all() {
    const reads = this.base.transaction(["files", "pieces"]);
    const [files, pieces] = [reads.objectStore("files"), reads.objectStore("pieces")];
    const [paths, abouts, keys, blobs] =
      await Promise.all([files.getAllKeys(), files.getAll(), pieces.getAllKeys(), pieces.getAll()].map(done));
    const of = new Map(paths.map(path => [path, { numbers: [], blobs: [] }]));
    keys.forEach(([path, number], index) => {
      of.get(path)?.numbers.push(number);
      of.get(path)?.blobs.push(blobs[index]);
    });
    return paths.map((path, index) => {
      const { numbers, blobs } = of.get(path);
      return pack({ ...abouts[index], file: path, new: true, pieces: numbers }, blobs);
    });
  }

  /** Does what these messages of the program say, all or nothing. */
  async keep(messages) {
    const writes = this.base.transaction(["files", "pieces"], "readwrite");
    const [files, pieces] = [writes.objectStore("files"), writes.objectStore("pieces")];
    for (const message of messages) {
      const { head, blobs } = unpack(message);
      const { file: path, is, length, saved } = head;
      if (is === "removed") files.delete(path);
      else files.put({ is, length, saved }, path);
      if (is !== "file" || head.new) pieces.delete(pieces_of(path));
      // a copy, or the whole message would be kept with each piece of it
      head.pieces?.forEach((number, index) => pieces.put(blobs[index].slice(), [path, number]));
    }
    await finished(writes);
  }
}
