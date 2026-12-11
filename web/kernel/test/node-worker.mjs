// Runs a web worker module (guest.js) in a Node worker_threads worker, with
// the few parts of the worker global scope it uses.
import { parentPort, workerData } from 'node:worker_threads';

globalThis.self = globalThis;
globalThis.postMessage = (msg, transfer) => parentPort.postMessage(msg, transfer);
globalThis.close = () => parentPort.close();
parentPort.on('message', (data) => globalThis.onmessage?.({ data }));
await import(workerData.url);
