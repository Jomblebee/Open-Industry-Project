// A cap on how many requests a page has open to one server at a time, with the rest waiting in order.
//
// A shared project can name any number of models, and a page that asks for thousands at once holds every answer in
// memory together.

export interface RequestPool {
  /** Run `job` when a slot is free. The slot is held until the promise `job` returns settles. */
  run<T>(job: () => Promise<T>): Promise<T>
  /** requests running now */
  readonly inFlight: number
  /** requests waiting for a slot */
  readonly waiting: number
  /** the most that ever ran at once */
  readonly peak: number
}

export function createRequestPool(max: number): RequestPool {
  const queue: (() => void)[] = []
  let inFlight = 0
  let peak = 0

  const next = (): void => {
    while (inFlight < max && queue.length > 0) {
      inFlight++
      if (inFlight > peak) peak = inFlight
      queue.shift()!()
    }
  }

  return {
    run<T>(job: () => Promise<T>): Promise<T> {
      return new Promise<T>((resolve, reject) => {
        queue.push(() => {
          let settled: Promise<T>
          try {
            settled = job()
          } catch (e) {
            settled = Promise.reject(e as Error)
          }
          // the slot is free before the caller hears, so a caller that asks again at once waits behind nobody
          const release = (): void => {
            inFlight--
            next()
          }
          settled.then(
            (value) => {
              release()
              resolve(value)
            },
            (error: unknown) => {
              release()
              reject(error as Error)
            },
          )
        })
        next()
      })
    },
    get inFlight() {
      return inFlight
    },
    get waiting() {
      return queue.length
    },
    get peak() {
      return peak
    },
  }
}
