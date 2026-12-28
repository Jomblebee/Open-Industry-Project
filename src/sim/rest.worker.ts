/// <reference lib="webworker" />
import { RestEngine, type RestRequest } from './restEngine'

const engine = new RestEngine()
let queue: Promise<void> = Promise.resolve()

self.onmessage = ({ data }: MessageEvent<RestRequest>) => {
  queue = queue.then(async () => {
    try {
      self.postMessage(await engine.handle(data))
    } catch (error) {
      self.postMessage({ seq: data.seq, error: String(error) })
    }
  })
}
