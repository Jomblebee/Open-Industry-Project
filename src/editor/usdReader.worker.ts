// The USD reader's own worker, kept off the network. A USD file can name layers and textures at any address, and the
// reader would fetch them. An import reads only the files the person picked, which arrive in the message, so the one
// address that fetch may reach is the reader's own WebAssembly.
import wasmUrl from '@huggingface/usd-web-viewer/wasm/usd_wasm_bg.wasm?url'

const load = self.fetch.bind(self)
const allowed = new URL(wasmUrl, self.location.href).href
self.fetch = (input, init) => {
  const url = new URL(input instanceof Request ? input.url : input, self.location.href).href
  // The reader reports a TypeError as a missing layer or texture, as it does a lost connection.
  return url === allowed ? load(input, init) : Promise.reject(new TypeError('Outside the selected USD files'))
}

// The reader takes over `onmessage` when it loads. It loads on the first message, after the guard above is in place.
// The check is for a build that leaves the reader out, which its package allows (vite.config.ts keeps it in).
const start = async (event: MessageEvent): Promise<void> => {
  try {
    await import('@huggingface/usd-web-viewer/worker')
    if (!self.onmessage || self.onmessage === start) throw new Error('The USD reader did not start')
    self.onmessage(event)
  } catch (error) {
    self.postMessage({ type: 'error', message: error instanceof Error ? error.message : String(error) })
  }
}
self.onmessage = start
