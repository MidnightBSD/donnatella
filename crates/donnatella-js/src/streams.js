// The Streams standard: ReadableStream (default readers and byte sources),
// WritableStream, TransformStream, the queuing strategies and the text
// encoder and decoder streams. Follows the standard's abstract operations.
(function () {
  'use strict';
  const global = globalThis;
  const INTERNAL = Symbol('internal');

  const deferred = () => {
    let resolve, reject;
    const promise = new Promise((a, b) => { resolve = a; reject = b; });
    const made = { promise, state: 'pending' };
    made.resolve = (value) => { if (made.state === 'pending') { made.state = 'fulfilled'; resolve(value); } };
    made.reject = (error) => { if (made.state === 'pending') { made.state = 'rejected'; reject(error); } };
    return made;
  };
  const resolved = (value) => Promise.resolve(value);
  const rejected = (error) => Promise.reject(error);
  const handled = (promise) => { promise.catch(() => {}); return promise; };
  const failed = (error) => { const made = deferred(); handled(made.promise); made.reject(error); return made; };
  const succeeded = (value) => { const made = deferred(); made.resolve(value); return made; };
  const uponPromise = (promise, fulfilled, broken) => { handled(promise.then(fulfilled, broken)); };
  const typeError = (message) => new TypeError(message);

  // a method of the underlying source or sink, called on it and made a promise
  const algorithm = (object, name, extra) => {
    const method = object[name];
    if (method === undefined) return () => resolved();
    if (typeof method !== 'function') throw typeError(`${name} is not a function`);
    return (...args) => {
      try { return resolved(Reflect.apply(method, object, extra ? [...args, ...extra] : args)); }
      catch (error) { return rejected(error); }
    };
  };
  const starter = (object, controller) => {
    const method = object.start;
    if (method === undefined) return () => undefined;
    if (typeof method !== 'function') throw typeError('start is not a function');
    return () => Reflect.apply(method, object, [controller]);
  };

  const highWaterMarkOf = (strategy, fallback) => {
    const given = strategy.highWaterMark;
    if (given === undefined) return fallback;
    const mark = Number(given);
    if (Number.isNaN(mark) || mark < 0) throw new RangeError('Invalid highWaterMark');
    return mark;
  };
  const sizeOf = (strategy) => {
    const size = strategy.size;
    if (size === undefined) return () => 1;
    if (typeof size !== 'function') throw typeError('size is not a function');
    return (chunk) => size(chunk);
  };
  const dictionary = (value) => {
    if (value === undefined || value === null) return {};
    if (typeof value !== 'object' && typeof value !== 'function') throw typeError('Expected an object');
    return value;
  };

  // queue-with-sizes
  const enqueueValue = (controller, value, size) => {
    const amount = Number(size);
    if (!(amount >= 0) || amount === Infinity) throw new RangeError('Invalid chunk size');
    controller.queue.push({ value, size: amount });
    controller.total += amount;
  };
  const dequeueValue = (controller) => {
    const { value, size } = controller.queue.shift();
    controller.total = Math.max(0, controller.total - size);
    return value;
  };
  const resetQueue = (controller) => { controller.queue = []; controller.total = 0; };

  // the state of each public object
  const states = new WeakMap();
  const of = (object, type) => {
    const state = states.get(object);
    if (!state || state.type !== type) throw typeError('Illegal invocation');
    return state;
  };
  const promiseOf = (object, type, read) => {
    try { return read(of(object, type)); } catch (error) { return rejected(error); }
  };

  // ---- readable streams ----

  const isLocked = (stream) => stream.reader !== undefined;

  const closeStream = (stream) => {
    stream.state = 'closed';
    const reader = stream.reader;
    if (!reader) return;
    reader.closed.resolve();
    if (!reader.byob) for (const request of reader.requests.splice(0)) request.close();
  };
  const errorStream = (stream, error) => {
    stream.state = 'errored';
    stream.storedError = error;
    const reader = stream.reader;
    if (!reader) return;
    handled(reader.closed.promise);
    reader.closed.reject(error);
    for (const request of reader.requests.splice(0)) request.error(error);
  };
  const cancelStream = (stream, reason) => {
    stream.disturbed = true;
    if (stream.state === 'closed') return resolved();
    if (stream.state === 'errored') return rejected(stream.storedError);
    closeStream(stream);
    const reader = stream.reader;
    if (reader && reader.byob) for (const request of reader.requests.splice(0)) request.close(undefined);
    return stream.controller.cancel(reason).then(() => undefined);
  };

  const canCloseOrEnqueue = (c) => !c.closeRequested && c.stream.state === 'readable';
  const desiredSize = (c) => {
    if (c.stream.state === 'errored') return null;
    if (c.stream.state === 'closed') return 0;
    return c.mark - c.total;
  };
  const shouldPull = (c) => {
    const stream = c.stream;
    if (!canCloseOrEnqueue(c) || !c.started) return false;
    if (stream.reader && stream.reader.requests.length) return true;
    return desiredSize(c) > 0;
  };
  const pullIfNeeded = (c) => {
    if (!shouldPull(c)) return;
    if (c.pulling) { c.pullAgain = true; return; }
    c.pulling = true;
    uponPromise(c.pullAlgorithm(), () => {
      c.pulling = false;
      if (c.pullAgain) { c.pullAgain = false; pullIfNeeded(c); }
    }, (error) => c.error(error));
  };
  const clearAlgorithms = (c) => { c.pullAlgorithm = undefined; c.cancelAlgorithm = undefined; c.size = undefined; };

  const baseController = (stream, mark, pull, cancel) => {
    const c = {
      stream, mark, pullAlgorithm: pull, cancelAlgorithm: cancel, queue: [], total: 0,
      started: false, closeRequested: false, pulling: false, pullAgain: false,
    };
    c.error = (error) => {
      if (stream.state !== 'readable') return;
      resetQueue(c);
      c.pending = [];
      clearAlgorithms(c);
      errorStream(stream, error);
    };
    c.cancel = (reason) => {
      resetQueue(c);
      c.pending = [];
      const cancelling = c.cancelAlgorithm(reason);
      clearAlgorithms(c);
      return cancelling;
    };
    return c;
  };
  const startController = (c, start) => {
    uponPromise(resolved(start()), () => { c.started = true; pullIfNeeded(c); }, (error) => c.error(error));
  };

  const defaultController = (stream, start, pull, cancel, mark, size) => {
    const c = baseController(stream, mark, pull, cancel);
    c.type = 'ReadableStreamDefaultController';
    c.size = size;
    c.read = (request) => {
      if (c.queue.length) {
        const chunk = dequeueValue(c);
        if (c.closeRequested && !c.queue.length) { clearAlgorithms(c); closeStream(stream); }
        else pullIfNeeded(c);
        request.chunk(chunk);
      } else {
        stream.reader.requests.push(request);
        pullIfNeeded(c);
      }
    };
    c.close = () => {
      if (!canCloseOrEnqueue(c)) return;
      c.closeRequested = true;
      if (!c.queue.length) { clearAlgorithms(c); closeStream(stream); }
    };
    c.enqueue = (chunk) => {
      if (!canCloseOrEnqueue(c)) return;
      const waiting = stream.reader && stream.reader.requests;
      if (waiting && waiting.length) {
        waiting.shift().chunk(chunk);
      } else {
        try { enqueueValue(c, chunk, c.size(chunk)); } catch (error) { c.error(error); throw error; }
      }
      pullIfNeeded(c);
    };
    stream.controller = c;
    c.public = new ReadableStreamDefaultController(INTERNAL);
    states.set(c.public, c);
    startController(c, start(c.public));
    return c;
  };

  // a byte source: chunks are copied into the queue, and a BYOB reader's view
  // is filled from it
  const byteController = (stream, start, pull, cancel, mark, chunkSize) => {
    const c = baseController(stream, mark, pull, cancel);
    c.type = 'ReadableByteStreamController';
    c.pending = [];
    const take = (length) => {
      const out = new Uint8Array(length);
      let at = 0;
      while (at < length) {
        const head = c.queue[0];
        const part = Math.min(length - at, head.value.length);
        out.set(head.value.subarray(0, part), at);
        at += part;
        c.total -= part;
        if (part === head.value.length) c.queue.shift();
        else head.value = head.value.subarray(part);
      }
      return out;
    };
    const drained = () => {
      if (c.closeRequested && !c.total) { clearAlgorithms(c); closeStream(stream); }
      else pullIfNeeded(c);
    };
    // copy what is queued into a waiting view; false if it needs more
    const fill = (into) => {
      const space = into.byteLength - into.filled;
      const usable = Math.min(c.total, space);
      if (into.filled + usable < into.minimum) {
        if (usable) { new Uint8Array(into.buffer, into.byteOffset + into.filled, usable).set(take(usable)); into.filled += usable; }
        return false;
      }
      let count = usable;
      count -= (into.filled + count) % into.width;
      if (count) { new Uint8Array(into.buffer, into.byteOffset + into.filled, count).set(take(count)); into.filled += count; }
      return true;
    };
    const viewOf = (into) => new into.View(into.buffer, into.byteOffset, into.filled / into.width);
    const serve = () => {
      const reader = stream.reader;
      if (!reader) return;
      while (reader.requests.length && c.total) {
        if (reader.byob) {
          const into = c.pending[0];
          if (!fill(into)) break;
          c.pending.shift();
          reader.requests.shift().chunk(viewOf(into));
        } else {
          reader.requests.shift().chunk(take(c.queue[0].value.length));
        }
      }
    };
    c.read = (request) => {
      if (c.total) {
        const chunk = take(c.queue[0].value.length);
        drained();
        request.chunk(chunk);
        return;
      }
      if (chunkSize !== undefined) c.pending.push({ buffer: new ArrayBuffer(chunkSize), byteOffset: 0, byteLength: chunkSize, filled: 0, width: 1, minimum: 1, View: Uint8Array, auto: true });
      stream.reader.requests.push(request);
      pullIfNeeded(c);
    };
    c.readInto = (view, minimum, request) => {
      const width = view instanceof DataView ? 1 : view.BYTES_PER_ELEMENT;
      const View = view.constructor;
      const { byteOffset, byteLength } = view;
      const into = { buffer: view.buffer.transfer(), byteOffset, byteLength, filled: 0, width, minimum: minimum * width, View };
      if (stream.state === 'closed') { request.close(new View(into.buffer, byteOffset, 0)); return; }
      if (c.total && !c.pending.length) {
        if (fill(into)) { const made = viewOf(into); drained(); request.chunk(made); return; }
        if (c.closeRequested) { const error = typeError('The stream closed within an element'); c.error(error); request.error(error); return; }
      }
      c.pending.push(into);
      stream.reader.requests.push(request);
      pullIfNeeded(c);
    };
    c.close = () => {
      if (!canCloseOrEnqueue(c)) throw typeError('The stream is not readable');
      if (c.total) { c.closeRequested = true; return; }
      const first = c.pending[0];
      if (first && first.filled % first.width !== 0) {
        const error = typeError('The stream closed within an element');
        c.error(error);
        throw error;
      }
      c.closeRequested = true;
      clearAlgorithms(c);
      closeStream(stream);
    };
    c.enqueue = (chunk) => {
      if (!ArrayBuffer.isView(chunk)) throw typeError('A byte stream takes buffer views');
      if (!chunk.byteLength || !chunk.buffer.byteLength) throw typeError('The chunk is empty');
      if (!canCloseOrEnqueue(c)) throw typeError('The stream is not readable');
      if (c.pending[0] && c.pending[0].buffer.detached) throw typeError('The requested buffer was detached');
      const { byteOffset, byteLength } = chunk;
      const bytes = new Uint8Array(chunk.buffer.transfer(), byteOffset, byteLength);
      if (c.pending[0] && c.pending[0].auto && !(stream.reader && !stream.reader.byob)) c.pending.shift();
      c.queue.push({ value: bytes });
      c.total += byteLength;
      if (c.pending[0] && c.pending[0].auto) c.pending.shift();
      serve();
      pullIfNeeded(c);
    };
    // the source filled the waiting view itself
    const respond = (written, buffer) => {
      const into = c.pending[0];
      if (!into) throw typeError('There is no request to respond to');
      into.buffer = buffer || into.buffer.transfer();
      if (stream.state === 'closed') {
        if (written !== 0) throw typeError('A closed stream takes no bytes');
        const reader = stream.reader;
        if (reader && reader.byob) while (reader.requests.length) reader.requests.shift().close(viewOf(c.pending.shift()));
        return;
      }
      if (written === 0) throw typeError('No bytes were written');
      if (into.filled + written > into.byteLength) throw new RangeError('Too many bytes');
      into.filled += written;
      if (into.filled >= into.minimum) {
        const spare = into.filled % into.width;
        if (spare) {
          const rest = new Uint8Array(into.buffer.slice(into.byteOffset + into.filled - spare, into.byteOffset + into.filled));
          c.queue.push({ value: rest });
          c.total += spare;
          into.filled -= spare;
        }
        c.pending.shift();
        const request = stream.reader && stream.reader.requests.shift();
        if (request) request.chunk(viewOf(into));
        serve();
      }
      pullIfNeeded(c);
    };
    c.byobRequest = () => {
      const into = c.pending[0];
      if (!into) return null;
      if (!c.request || c.request.into !== into || c.request.filled !== into.filled || c.request.buffer !== into.buffer) {
        const view = new Uint8Array(into.buffer, into.byteOffset + into.filled, into.byteLength - into.filled);
        const object = new ReadableStreamBYOBRequest(INTERNAL);
        const state = { type: 'ReadableStreamBYOBRequest', view, closed: () => stream.state === 'closed' };
        state.respond = (written, replacement) => {
          if (state.view === null) throw typeError('The request was already answered');
          state.view = null;
          c.request = undefined;
          respond(written, replacement);
        };
        states.set(object, state);
        c.request = { object, into, filled: into.filled, buffer: into.buffer };
      }
      return c.request.object;
    };
    stream.controller = c;
    c.public = new ReadableByteStreamController(INTERNAL);
    states.set(c.public, c);
    startController(c, start(c.public));
    return c;
  };

  const newStream = () => {
    const state = { type: 'ReadableStream', state: 'readable', disturbed: false, reader: undefined };
    return state;
  };
  const createReadable = (start, pull, cancel, mark = 1, size = () => 1) => {
    const object = Object.create(ReadableStream.prototype);
    const stream = newStream();
    states.set(object, stream);
    stream.public = object;
    defaultController(stream, () => start, pull, cancel, mark, size);
    return object;
  };

  // readers

  const setUpReader = (object, stream, byob) => {
    if (isLocked(stream)) throw typeError('The stream is locked to a reader');
    if (byob && (!stream.controller || stream.controller.type !== 'ReadableByteStreamController')) {
      throw typeError('A BYOB reader needs a byte stream');
    }
    const reader = { type: byob ? 'ReadableStreamBYOBReader' : 'ReadableStreamDefaultReader', byob, stream, requests: [], closed: deferred() };
    handled(reader.closed.promise);
    stream.reader = reader;
    if (stream.state === 'closed') reader.closed.resolve();
    if (stream.state === 'errored') reader.closed.reject(stream.storedError);
    states.set(object, reader);
    return reader;
  };
  const releaseReader = (reader) => {
    const stream = reader.stream;
    if (!stream) return;
    const error = typeError('The reader was released');
    if (stream.state === 'readable') reader.closed.reject(error);
    else { reader.closed = failed(error); }
    if (stream.controller.pending && stream.controller.pending.length) {
      stream.controller.pending.length = 1;
      stream.controller.pending[0].auto = true;
    }
    stream.reader = undefined;
    reader.stream = undefined;
    for (const request of reader.requests.splice(0)) request.error(error);
  };
  const readFrom = (reader, request) => {
    const stream = reader.stream;
    stream.disturbed = true;
    if (stream.state === 'closed') request.close();
    else if (stream.state === 'errored') request.error(stream.storedError);
    else stream.controller.read(request);
  };
  const acquire = (stream) => {
    const object = Object.create(ReadableStreamDefaultReader.prototype);
    return setUpReader(object, stream, false);
  };

  class ReadableStreamDefaultReader {
    constructor(stream) { setUpReader(this, of(stream, 'ReadableStream'), false); }
    get closed() { return promiseOf(this, 'ReadableStreamDefaultReader', (r) => r.closed.promise); }
    cancel(reason = undefined) {
      return promiseOf(this, 'ReadableStreamDefaultReader', (r) =>
        r.stream ? cancelStream(r.stream, reason) : rejected(typeError('The reader was released')));
    }
    read() {
      return promiseOf(this, 'ReadableStreamDefaultReader', (r) => {
        if (!r.stream) return rejected(typeError('The reader was released'));
        return new Promise((resolve, reject) => readFrom(r, {
          chunk: (value) => resolve({ value, done: false }),
          close: () => resolve({ value: undefined, done: true }),
          error: reject,
        }));
      });
    }
    releaseLock() { releaseReader(of(this, 'ReadableStreamDefaultReader')); }
  }

  class ReadableStreamBYOBReader {
    constructor(stream) { setUpReader(this, of(stream, 'ReadableStream'), true); }
    get closed() { return promiseOf(this, 'ReadableStreamBYOBReader', (r) => r.closed.promise); }
    cancel(reason = undefined) {
      return promiseOf(this, 'ReadableStreamBYOBReader', (r) =>
        r.stream ? cancelStream(r.stream, reason) : rejected(typeError('The reader was released')));
    }
    read(view, options = {}) {
      return promiseOf(this, 'ReadableStreamBYOBReader', (r) => {
        if (!ArrayBuffer.isView(view)) throw typeError('Expected a buffer view');
        if (!view.byteLength || !view.buffer.byteLength) throw typeError('The view is empty');
        const given = options && options.min;
        const minimum = given === undefined ? 1 : Number(given);
        if (!(minimum >= 1)) throw typeError('min must be at least 1');
        const length = view instanceof DataView ? view.byteLength : view.length;
        if (minimum > length) throw new RangeError('min is larger than the view');
        if (!r.stream) throw typeError('The reader was released');
        return new Promise((resolve, reject) => {
          r.stream.disturbed = true;
          if (r.stream.state === 'errored') { reject(r.stream.storedError); return; }
          r.stream.controller.readInto(view, minimum, {
            chunk: (value) => resolve({ value, done: false }),
            close: (value) => resolve({ value, done: true }),
            error: reject,
          });
        });
      });
    }
    releaseLock() { releaseReader(of(this, 'ReadableStreamBYOBReader')); }
  }

  class ReadableStreamDefaultController {
    constructor(key) { if (key !== INTERNAL) throw typeError('Illegal constructor'); }
    get desiredSize() { return desiredSize(of(this, 'ReadableStreamDefaultController')); }
    close() {
      const c = of(this, 'ReadableStreamDefaultController');
      if (!canCloseOrEnqueue(c)) throw typeError('The stream is not readable');
      c.close();
    }
    enqueue(chunk = undefined) {
      const c = of(this, 'ReadableStreamDefaultController');
      if (!canCloseOrEnqueue(c)) throw typeError('The stream is not readable');
      c.enqueue(chunk);
    }
    error(error = undefined) { of(this, 'ReadableStreamDefaultController').error(error); }
  }

  class ReadableByteStreamController {
    constructor(key) { if (key !== INTERNAL) throw typeError('Illegal constructor'); }
    get byobRequest() { return of(this, 'ReadableByteStreamController').byobRequest(); }
    get desiredSize() { return desiredSize(of(this, 'ReadableByteStreamController')); }
    close() { of(this, 'ReadableByteStreamController').close(); }
    enqueue(chunk) { of(this, 'ReadableByteStreamController').enqueue(chunk); }
    error(error = undefined) { of(this, 'ReadableByteStreamController').error(error); }
  }

  class ReadableStreamBYOBRequest {
    constructor(key) { if (key !== INTERNAL) throw typeError('Illegal constructor'); }
    get view() { return of(this, 'ReadableStreamBYOBRequest').view; }
    respond(written) { of(this, 'ReadableStreamBYOBRequest').respond(Number(written)); }
    respondWithNewView(view) {
      const state = of(this, 'ReadableStreamBYOBRequest');
      if (!ArrayBuffer.isView(view)) throw typeError('Expected a buffer view');
      if (state.view === null) throw typeError('The request was already answered');
      if (state.closed() ? view.byteLength !== 0 : view.byteLength === 0) throw typeError('The view has the wrong length');
      if (view.byteOffset !== state.view.byteOffset) throw new RangeError('The view starts elsewhere');
      if (view.byteLength > state.view.byteLength) throw new RangeError('The view is too long');
      if (view.buffer.detached || state.view.buffer.detached) throw typeError('The buffer is detached');
      if (view.buffer.byteLength !== state.view.buffer.byteLength) throw new RangeError('The buffer has another size');
      const length = view.byteLength;
      state.respond(length, view.buffer.transfer());
    }
  }

  class ReadableStream {
    constructor(underlyingSource = undefined, strategy = undefined) {
      const source = underlyingSource === undefined ? {} : underlyingSource;
      if (source === null || (typeof source !== 'object' && typeof source !== 'function')) {
        throw typeError('The source must be an object');
      }
      const options = dictionary(strategy);
      const stream = newStream();
      stream.public = this;
      states.set(this, stream);
      const type = source.type;
      if (type !== undefined && `${type}` !== 'bytes') throw typeError('Unknown source type');
      if (type !== undefined) {
        if (options.size !== undefined) throw new RangeError('A byte stream has no size function');
        const mark = highWaterMarkOf(options, 0);
        let chunkSize = source.autoAllocateChunkSize;
        if (chunkSize !== undefined) {
          chunkSize = Number(chunkSize);
          if (!(chunkSize > 0) || !Number.isFinite(chunkSize)) throw typeError('Invalid autoAllocateChunkSize');
        }
        let controller;
        const pull = algorithm(source, 'pull');
        const cancel = algorithm(source, 'cancel');
        byteController(stream, (made) => { controller = made; return starter(source, made); },
          () => pull(controller), cancel, mark, chunkSize);
      } else {
        const size = sizeOf(options);
        const mark = highWaterMarkOf(options, 1);
        let controller;
        const pull = algorithm(source, 'pull');
        const cancel = algorithm(source, 'cancel');
        defaultController(stream, (made) => { controller = made; return starter(source, made); },
          () => pull(controller), cancel, mark, size);
      }
    }

    static from(iterable) {
      if (iterable === null || (typeof iterable !== 'object' && typeof iterable !== 'function')) {
        throw typeError('Expected an iterable object');
      }
      const asyncMethod = iterable[Symbol.asyncIterator];
      let iterator;
      let sync = false;
      if (asyncMethod !== undefined && asyncMethod !== null) {
        iterator = Reflect.apply(asyncMethod, iterable, []);
      } else {
        iterator = Reflect.apply(iterable[Symbol.iterator], iterable, []);
        sync = true;
      }
      if (iterator === null || (typeof iterator !== 'object' && typeof iterator !== 'function')) throw typeError('Not an iterator');
      const next = iterator.next;
      let controller;
      const object = createReadable((made) => { controller = made; },
        async () => {
          const result = await Reflect.apply(next, iterator, []);
          if (result === null || typeof result !== 'object') throw typeError('Not an iterator result');
          if (result.done) controller.close();
          else controller.enqueue(sync ? await result.value : result.value);
        },
        async (reason) => {
          const stop = iterator.return;
          if (stop === undefined || stop === null) return;
          const result = await Reflect.apply(stop, iterator, [reason]);
          if (result === null || typeof result !== 'object') throw typeError('Not an iterator result');
        }, 0);
      controller = states.get(object).controller.public;
      return object;
    }

    get locked() { return isLocked(of(this, 'ReadableStream')); }
    cancel(reason = undefined) {
      return promiseOf(this, 'ReadableStream', (s) =>
        isLocked(s) ? rejected(typeError('The stream is locked')) : cancelStream(s, reason));
    }
    getReader(options = undefined) {
      const stream = of(this, 'ReadableStream');
      const mode = dictionary(options).mode;
      if (mode === undefined) return new ReadableStreamDefaultReader(this);
      if (`${mode}` !== 'byob') throw typeError('Unknown reader mode');
      return new ReadableStreamBYOBReader(stream.public);
    }
    pipeThrough(transform, options = undefined) {
      const stream = of(this, 'ReadableStream');
      if (transform === null || typeof transform !== 'object') throw typeError('Expected a transform');
      const readable = transform.readable;
      of(readable, 'ReadableStream');
      const writable = transform.writable;
      const destination = of(writable, 'WritableStream');
      const given = pipeOptions(options);
      if (isLocked(stream)) throw typeError('The stream is locked');
      if (destination.writer !== undefined) throw typeError('The destination is locked');
      handled(pipe(stream, destination, given));
      return readable;
    }
    pipeTo(destination, options = undefined) {
      try {
        const stream = of(this, 'ReadableStream');
        const target = of(destination, 'WritableStream');
        const given = pipeOptions(options);
        if (isLocked(stream)) throw typeError('The stream is locked');
        if (target.writer !== undefined) throw typeError('The destination is locked');
        return pipe(stream, target, given);
      } catch (error) {
        return rejected(error);
      }
    }
    tee() {
      const stream = of(this, 'ReadableStream');
      return tee(stream);
    }
    values(options = undefined) {
      const stream = of(this, 'ReadableStream');
      const preventCancel = !!dictionary(options).preventCancel;
      const reader = acquire(stream);
      let finished = false;
      let ongoing;
      const step = () => {
        if (finished) return resolved({ value: undefined, done: true });
        if (!reader.stream) return rejected(typeError('The reader was released'));
        return new Promise((resolve, reject) => readFrom(reader, {
          chunk: (value) => resolve({ value, done: false }),
          close: () => { finished = true; releaseReader(reader); resolve({ value: undefined, done: true }); },
          error: (error) => { finished = true; releaseReader(reader); reject(error); },
        }));
      };
      const finish = (value) => {
        if (finished) return resolved({ value, done: true });
        finished = true;
        if (!preventCancel) {
          const cancelling = cancelStream(reader.stream, value);
          releaseReader(reader);
          return cancelling.then(() => ({ value, done: true }));
        }
        releaseReader(reader);
        return resolved({ value, done: true });
      };
      const chain = (work) => {
        ongoing = ongoing ? ongoing.then(work, work) : work();
        return ongoing;
      };
      return Object.assign(Object.create(asyncIteratorPrototype), {
        [INTERNAL]: { next: () => chain(step), return: (value) => chain(() => finish(value)) },
        // (the iterator's own methods live on the shared prototype)
      });
    }
  }
  const baseAsyncIterator = Object.getPrototypeOf(Object.getPrototypeOf(async function* () {}).prototype);
  const asyncIteratorPrototype = Object.create(baseAsyncIterator, {
    next: { value: function next() { return this[INTERNAL] ? this[INTERNAL].next() : rejected(typeError('Illegal invocation')); }, writable: true, enumerable: true, configurable: true },
    return: { value: { return(value) { return this[INTERNAL] ? this[INTERNAL].return(value) : rejected(typeError('Illegal invocation')); } }.return, writable: true, enumerable: true, configurable: true },
  });
  Object.defineProperty(ReadableStream.prototype, Symbol.asyncIterator, {
    value: ReadableStream.prototype.values, writable: true, configurable: true,
  });

  const pipeOptions = (options) => {
    const given = dictionary(options);
    const preventAbort = !!given.preventAbort;
    const preventCancel = !!given.preventCancel;
    const preventClose = !!given.preventClose;
    const signal = given.signal;
    if (signal !== undefined && !(global.AbortSignal && signal instanceof global.AbortSignal)) {
      throw typeError('signal must be an AbortSignal');
    }
    return { preventAbort, preventCancel, preventClose, signal };
  };

  const pipe = (source, destination, { preventAbort, preventCancel, preventClose, signal }) => {
    const reader = acquire(source);
    const writer = setUpWriter(Object.create(WritableStreamDefaultWriter.prototype), destination);
    source.disturbed = true;
    let shuttingDown = false;
    let currentWrite = resolved();
    return new Promise((resolve, reject) => {
      const finalize = (isError, error) => {
        releaseWriter(writer);
        releaseReader(reader);
        if (signal !== undefined) signal.removeEventListener('abort', onAbort);
        if (isError) reject(error); else resolve(undefined);
      };
      const writesDone = () => {
        const last = currentWrite;
        return last.then(() => (last !== currentWrite ? writesDone() : undefined));
      };
      const shutdown = (action, isError, error) => {
        if (shuttingDown) return;
        shuttingDown = true;
        const act = () => {
          if (!action) { finalize(isError, error); return; }
          uponPromise(action(), () => finalize(isError, error), (failure) => finalize(true, failure));
        };
        if (destination.state === 'writable' && !closeQueuedOrInFlight(destination)) uponPromise(writesDone(), act, act);
        else act();
      };
      const onAbort = () => {
        const error = signal.reason;
        const actions = [];
        if (!preventAbort) actions.push(() => (destination.state === 'writable' ? abortStream(destination, error) : resolved()));
        if (!preventCancel) actions.push(() => (source.state === 'readable' ? cancelStream(source, error) : resolved()));
        shutdown(() => Promise.all(actions.map((action) => action())), true, error);
      };
      if (signal !== undefined) {
        if (signal.aborted) { onAbort(); return; }
        signal.addEventListener('abort', onAbort);
      }
      const whenErrored = (stream, promise, action) => {
        if (stream.state === 'errored') action(stream.storedError);
        else uponPromise(promise, () => {}, action);
      };
      const sourceFailed = (error) => shutdown(preventAbort ? null : () => abortStream(destination, error), true, error);
      const destinationFailed = (error) => shutdown(preventCancel ? null : () => cancelStream(source, error), true, error);
      const sourceClosed = () => shutdown(preventClose ? null : () => closeWithPropagation(writer), false);
      whenErrored(source, reader.closed.promise, sourceFailed);
      whenErrored(destination, writer.closed.promise, destinationFailed);
      if (source.state === 'closed') sourceClosed();
      else uponPromise(reader.closed.promise, sourceClosed, () => {});
      if (closeQueuedOrInFlight(destination) || destination.state === 'closed') {
        const error = typeError('The destination closed before the pipe finished');
        shutdown(preventCancel ? null : () => cancelStream(source, error), true, error);
      }
      const step = () => {
        if (shuttingDown) return resolved(true);
        return writer.ready.promise.then(() => new Promise((resolveRead, rejectRead) => {
          if (shuttingDown) { resolveRead(true); return; }
          readFrom(reader, {
            chunk: (chunk) => {
              currentWrite = writerWrite(writer, chunk).then(undefined, () => {});
              resolveRead(false);
            },
            close: () => resolveRead(true),
            error: rejectRead,
          });
        }));
      };
      const loop = () => uponPromise(step(), (done) => { if (!done) loop(); }, () => {});
      loop();
    });
  };

  const tee = (stream) => {
    const reader = acquire(stream);
    const bytes = stream.controller.type === 'ReadableByteStreamController';
    let reading = false, again = false;
    const canceled = [false, false];
    const reasons = [undefined, undefined];
    const branches = [];
    const cancelled = deferred();
    const controllers = () => branches.map((branch) => states.get(branch).controller);
    const pull = () => {
      if (reading) { again = true; return resolved(); }
      reading = true;
      readFrom(reader, {
        chunk: (chunk) => queueMicrotask(() => {
          again = false;
          controllers().forEach((c, i) => {
            if (!canceled[i] && canCloseOrEnqueue(c)) c.enqueue(bytes && i === 1 && !canceled[0] ? chunk.slice() : (bytes && !canceled[1] && i === 0 ? chunk.slice() : chunk));
          });
          reading = false;
          if (again) pull();
        }),
        close: () => {
          reading = false;
          controllers().forEach((c, i) => {
            if (canceled[i] || !canCloseOrEnqueue(c)) return;
            c.close();
            // a waiting BYOB read gets its view back, empty
            if (bytes && c.pending.length) c.byobRequest().respond(0);
          });
          if (!canceled[0] || !canceled[1]) cancelled.resolve();
        },
        error: () => { reading = false; },
      });
      return resolved();
    };
    const cancel = (index) => (reason) => {
      canceled[index] = true;
      reasons[index] = reason;
      if (canceled[1 - index]) cancelled.resolve(cancelStream(stream, reasons));
      return cancelled.promise;
    };
    for (const index of [0, 1]) {
      if (bytes) {
        branches.push(new ReadableStream({ type: 'bytes', pull, cancel: cancel(index) }));
      } else {
        branches.push(createReadable(() => {}, pull, cancel(index)));
      }
    }
    uponPromise(reader.closed.promise, () => {}, (error) => {
      controllers().forEach((c) => c.error(error));
      if (!canceled[0] || !canceled[1]) cancelled.resolve();
    });
    return branches;
  };

  // ---- writable streams ----

  const CLOSE = Symbol('close');
  const closeQueuedOrInFlight = (stream) => stream.closeRequest !== undefined || stream.inFlightClose !== undefined;
  const hasInFlight = (stream) => stream.inFlightWrite !== undefined || stream.inFlightClose !== undefined;

  const startErroring = (stream, reason) => {
    stream.state = 'erroring';
    stream.storedError = reason;
    const writer = stream.writer;
    if (writer) ensureReadyRejected(writer, reason);
    if (!hasInFlight(stream) && stream.controller.started) finishErroring(stream);
  };
  const finishErroring = (stream) => {
    stream.state = 'errored';
    resetQueue(stream.controller);
    const error = stream.storedError;
    for (const request of stream.writeRequests.splice(0)) request.reject(error);
    const abort = stream.pendingAbort;
    if (abort === undefined) { rejectCloseAndClosed(stream); return; }
    stream.pendingAbort = undefined;
    if (abort.wasErroring) { abort.promise.reject(error); rejectCloseAndClosed(stream); return; }
    const aborting = stream.controller.abortAlgorithm(abort.reason);
    clearSink(stream.controller);
    uponPromise(aborting, () => { abort.promise.resolve(); rejectCloseAndClosed(stream); },
      (failure) => { abort.promise.reject(failure); rejectCloseAndClosed(stream); });
  };
  const rejectCloseAndClosed = (stream) => {
    if (stream.closeRequest !== undefined) {
      stream.closeRequest.reject(stream.storedError);
      stream.closeRequest = undefined;
    }
    const writer = stream.writer;
    if (writer) { handled(writer.closed.promise); writer.closed.reject(stream.storedError); }
  };
  const dealWithRejection = (stream, error) => {
    if (stream.state === 'writable') startErroring(stream, error);
    else finishErroring(stream);
  };
  const updateBackpressure = (stream, backpressure) => {
    const writer = stream.writer;
    if (writer && backpressure !== stream.backpressure) {
      if (backpressure) { writer.ready = deferred(); handled(writer.ready.promise); }
      else writer.ready.resolve();
    }
    stream.backpressure = backpressure;
  };
  const ensureReadyRejected = (writer, error) => {
    if (writer.ready.state === 'pending') writer.ready.reject(error);
    else writer.ready = failed(error);
    handled(writer.ready.promise);
  };
  const ensureClosedRejected = (writer, error) => {
    if (writer.closed.state === 'pending') writer.closed.reject(error);
    else writer.closed = failed(error);
    handled(writer.closed.promise);
  };

  const abortStream = (stream, reason) => {
    if (stream.state === 'closed' || stream.state === 'errored') return resolved();
    stream.controller.abortController && stream.controller.abortController.abort(reason);
    const state = stream.state;
    if (state === 'closed' || state === 'errored') return resolved();
    if (stream.pendingAbort !== undefined) return stream.pendingAbort.promise.promise;
    const wasErroring = state === 'erroring';
    const promise = deferred();
    stream.pendingAbort = { promise, reason: wasErroring ? undefined : reason, wasErroring };
    if (!wasErroring) startErroring(stream, reason);
    return promise.promise;
  };
  const closeWritable = (stream) => {
    if (stream.state === 'closed' || stream.state === 'errored') return rejected(typeError('The stream is already closed'));
    const promise = deferred();
    stream.closeRequest = promise;
    const writer = stream.writer;
    if (writer && stream.backpressure && stream.state === 'writable') writer.ready.resolve();
    stream.controller.queue.push({ value: CLOSE, size: 0 });
    advance(stream.controller);
    return promise.promise;
  };

  const clearSink = (c) => { c.writeAlgorithm = undefined; c.closeAlgorithm = undefined; c.abortAlgorithm = undefined; c.size = undefined; };
  const writableDesired = (c) => c.mark - c.total;
  const errorWritable = (c, error) => {
    if (c.stream.state !== 'writable') return;
    clearSink(c);
    startErroring(c.stream, error);
  };
  const advance = (c) => {
    const stream = c.stream;
    if (!c.started || stream.inFlightWrite !== undefined) return;
    if (stream.state === 'erroring') { finishErroring(stream); return; }
    if (!c.queue.length) return;
    const { value } = c.queue[0];
    if (value === CLOSE) {
      stream.inFlightClose = stream.closeRequest;
      stream.closeRequest = undefined;
      dequeueValue(c);
      const closing = c.closeAlgorithm();
      clearSink(c);
      uponPromise(closing, () => {
        stream.inFlightClose.resolve();
        stream.inFlightClose = undefined;
        if (stream.state === 'erroring') {
          stream.storedError = undefined;
          if (stream.pendingAbort !== undefined) { stream.pendingAbort.promise.resolve(); stream.pendingAbort = undefined; }
        }
        stream.state = 'closed';
        if (stream.writer) stream.writer.closed.resolve();
      }, (error) => {
        stream.inFlightClose.reject(error);
        stream.inFlightClose = undefined;
        if (stream.pendingAbort !== undefined) { stream.pendingAbort.promise.reject(error); stream.pendingAbort = undefined; }
        dealWithRejection(stream, error);
      });
    } else {
      stream.inFlightWrite = stream.writeRequests.shift();
      uponPromise(c.writeAlgorithm(value), () => {
        stream.inFlightWrite.resolve();
        stream.inFlightWrite = undefined;
        const state = stream.state;
        dequeueValue(c);
        if (!closeQueuedOrInFlight(stream) && state === 'writable') updateBackpressure(stream, writableDesired(c) <= 0);
        advance(c);
      }, (error) => {
        if (stream.state === 'writable') clearSink(c);
        stream.inFlightWrite.reject(error);
        stream.inFlightWrite = undefined;
        dealWithRejection(stream, error);
      });
    }
  };

  const setUpWritable = (stream, start, write, close, abort, mark, size) => {
    const c = {
      type: 'WritableStreamDefaultController', stream, queue: [], total: 0, started: false, mark, size,
      writeAlgorithm: write, closeAlgorithm: close, abortAlgorithm: abort,
      abortController: global.AbortController ? new global.AbortController() : undefined,
    };
    stream.controller = c;
    c.public = new WritableStreamDefaultController(INTERNAL);
    states.set(c.public, c);
    updateBackpressure(stream, writableDesired(c) <= 0);
    uponPromise(resolved(start(c.public)()), () => { c.started = true; advance(c); },
      (error) => { c.started = true; dealWithRejection(stream, error); });
    return c;
  };
  const newWritable = () => ({
    type: 'WritableStream', state: 'writable', writer: undefined, writeRequests: [], backpressure: false,
    inFlightWrite: undefined, inFlightClose: undefined, closeRequest: undefined, pendingAbort: undefined,
  });

  const setUpWriter = (object, stream) => {
    if (stream.writer !== undefined) throw typeError('The stream is locked to a writer');
    const writer = { type: 'WritableStreamDefaultWriter', stream };
    stream.writer = writer;
    const state = stream.state;
    writer.ready = deferred();
    writer.closed = deferred();
    handled(writer.ready.promise);
    handled(writer.closed.promise);
    if (state === 'writable') {
      if (closeQueuedOrInFlight(stream) || !stream.backpressure) writer.ready.resolve();
    } else if (state === 'erroring') {
      writer.ready.reject(stream.storedError);
    } else if (state === 'closed') {
      writer.ready.resolve();
      writer.closed.resolve();
    } else {
      writer.ready.reject(stream.storedError);
      writer.closed.reject(stream.storedError);
    }
    states.set(object, writer);
    return writer;
  };
  const releaseWriter = (writer) => {
    const stream = writer.stream;
    if (!stream) return;
    const error = typeError('The writer was released');
    ensureReadyRejected(writer, error);
    ensureClosedRejected(writer, error);
    stream.writer = undefined;
    writer.stream = undefined;
  };
  const writerWrite = (writer, chunk) => {
    const stream = writer.stream;
    const c = stream.controller;
    let size = 1;
    if (c.size !== undefined) {
      try { size = c.size(chunk); } catch (error) { errorWritable(c, error); }
    }
    if (stream !== writer.stream) return rejected(typeError('The writer was released'));
    let state = stream.state;
    if (state === 'errored') return rejected(stream.storedError);
    if (closeQueuedOrInFlight(stream) || state === 'closed') return rejected(typeError('The stream is closing or closed'));
    if (state === 'erroring') return rejected(stream.storedError);
    const promise = deferred();
    stream.writeRequests.push(promise);
    try {
      enqueueValue(c, chunk, size);
      state = stream.state;
      if (!closeQueuedOrInFlight(stream) && state === 'writable') updateBackpressure(stream, writableDesired(c) <= 0);
      advance(c);
    } catch (error) {
      errorWritable(c, error);
    }
    return promise.promise;
  };
  const closeWithPropagation = (writer) => {
    const stream = writer.stream;
    if (closeQueuedOrInFlight(stream) || stream.state === 'closed') return resolved();
    if (stream.state === 'errored') return rejected(stream.storedError);
    return closeWritable(stream);
  };

  class WritableStream {
    constructor(underlyingSink = undefined, strategy = undefined) {
      const sink = underlyingSink === undefined ? {} : underlyingSink;
      if (sink === null || (typeof sink !== 'object' && typeof sink !== 'function')) throw typeError('The sink must be an object');
      const options = dictionary(strategy);
      const stream = newWritable();
      states.set(this, stream);
      if (sink.type !== undefined) throw new RangeError('Unknown sink type');
      const size = sizeOf(options);
      const mark = highWaterMarkOf(options, 1);
      let controller;
      const write = algorithm(sink, 'write');
      const close = algorithm(sink, 'close');
      const abort = algorithm(sink, 'abort');
      setUpWritable(stream, (made) => { controller = made; return starter(sink, made); },
        (chunk) => write(chunk, controller), close, abort, mark, size);
    }
    get locked() { return of(this, 'WritableStream').writer !== undefined; }
    abort(reason = undefined) {
      return promiseOf(this, 'WritableStream', (s) =>
        s.writer !== undefined ? rejected(typeError('The stream is locked')) : abortStream(s, reason));
    }
    close() {
      return promiseOf(this, 'WritableStream', (s) => {
        if (s.writer !== undefined) return rejected(typeError('The stream is locked'));
        if (closeQueuedOrInFlight(s)) return rejected(typeError('The stream is already closing'));
        return closeWritable(s);
      });
    }
    getWriter() { return new WritableStreamDefaultWriter(this); }
  }

  class WritableStreamDefaultWriter {
    constructor(stream) { setUpWriter(this, of(stream, 'WritableStream')); }
    get closed() { return promiseOf(this, 'WritableStreamDefaultWriter', (w) => w.closed.promise); }
    get desiredSize() {
      const w = of(this, 'WritableStreamDefaultWriter');
      if (!w.stream) throw typeError('The writer was released');
      const state = w.stream.state;
      if (state === 'errored' || state === 'erroring') return null;
      return state === 'closed' ? 0 : writableDesired(w.stream.controller);
    }
    get ready() { return promiseOf(this, 'WritableStreamDefaultWriter', (w) => w.ready.promise); }
    abort(reason = undefined) {
      return promiseOf(this, 'WritableStreamDefaultWriter', (w) =>
        w.stream ? abortStream(w.stream, reason) : rejected(typeError('The writer was released')));
    }
    close() {
      return promiseOf(this, 'WritableStreamDefaultWriter', (w) => {
        if (!w.stream) return rejected(typeError('The writer was released'));
        if (closeQueuedOrInFlight(w.stream)) return rejected(typeError('The stream is already closing'));
        return closeWritable(w.stream);
      });
    }
    releaseLock() { releaseWriter(of(this, 'WritableStreamDefaultWriter')); }
    write(chunk = undefined) {
      return promiseOf(this, 'WritableStreamDefaultWriter', (w) =>
        w.stream ? writerWrite(w, chunk) : rejected(typeError('The writer was released')));
    }
  }

  class WritableStreamDefaultController {
    constructor(key) { if (key !== INTERNAL) throw typeError('Illegal constructor'); }
    get signal() { return of(this, 'WritableStreamDefaultController').abortController.signal; }
    error(error = undefined) { errorWritable(of(this, 'WritableStreamDefaultController'), error); }
  }

  // ---- transform streams ----

  const setUpTransform = (object, transformer, writableStrategy, readableStrategy) => {
    const writableMark = highWaterMarkOf(writableStrategy, 1);
    const writableSize = sizeOf(writableStrategy);
    const readableMark = highWaterMarkOf(readableStrategy, 0);
    const readableSize = sizeOf(readableStrategy);
    const transform = { type: 'TransformStream', backpressure: undefined, change: undefined, finishing: undefined };
    states.set(object, transform);
    const startPromise = deferred();
    const c = { type: 'TransformStreamDefaultController', transform };
    c.public = new TransformStreamDefaultController(INTERNAL);
    states.set(c.public, c);
    transform.controller = c;

    const apply = transformer.transform;
    if (apply !== undefined && typeof apply !== 'function') throw typeError('transform is not a function');
    c.transformAlgorithm = apply === undefined
      ? (chunk) => { try { enqueueTransformed(c, chunk); return resolved(); } catch (error) { return rejected(error); } }
      : (chunk) => { try { return resolved(Reflect.apply(apply, transformer, [chunk, c.public])); } catch (error) { return rejected(error); } };
    const flush = algorithm(transformer, 'flush');
    c.flushAlgorithm = () => flush(c.public);
    c.cancelAlgorithm = algorithm(transformer, 'cancel');

    const writable = Object.create(WritableStream.prototype);
    const sink = newWritable();
    states.set(writable, sink);
    const readable = Object.create(ReadableStream.prototype);
    const source = newStream();
    source.public = readable;
    states.set(readable, source);
    transform.writable = writable;
    transform.readable = readable;
    transform.sink = sink;
    transform.source = source;

    const performTransform = (chunk) => c.transformAlgorithm(chunk).then(undefined, (error) => {
      errorTransform(transform, error);
      throw error;
    });
    // one of close, abort or cancel runs, and the others share its result
    const finish = (run, done, broken) => {
      if (transform.finishing !== undefined) return transform.finishing.promise;
      const finishing = transform.finishing = deferred();
      handled(finishing.promise);
      const running = run();
      c.transformAlgorithm = c.flushAlgorithm = c.cancelAlgorithm = undefined;
      uponPromise(running, () => done(finishing), (error) => broken(finishing, error));
      return finishing.promise;
    };
    setUpWritable(sink, () => () => startPromise.promise,
      (chunk) => {
        if (transform.backpressure) {
          return transform.change.promise.then(() => {
            if (sink.state === 'erroring') throw sink.storedError;
            return performTransform(chunk);
          });
        }
        return performTransform(chunk);
      },
      () => finish(c.flushAlgorithm, (finishing) => {
        if (source.state === 'errored') finishing.reject(source.storedError);
        else { source.controller.close(); finishing.resolve(); }
      }, (finishing, error) => { source.controller.error(error); finishing.reject(error); }),
      (reason) => finish(() => c.cancelAlgorithm(reason), (finishing) => {
        if (source.state === 'errored') finishing.reject(source.storedError);
        else { source.controller.error(reason); finishing.resolve(); }
      }, (finishing, error) => { source.controller.error(error); finishing.reject(error); }),
      writableMark, writableSize);

    defaultController(source, () => () => startPromise.promise,
      () => { setBackpressure(transform, false); return transform.change.promise; },
      (reason) => finish(() => c.cancelAlgorithm(reason), (finishing) => {
        if (sink.state === 'errored') finishing.reject(sink.storedError);
        else { errorWritable(sink.controller, reason); unblock(transform); finishing.resolve(); }
      }, (finishing, error) => { errorWritable(sink.controller, error); unblock(transform); finishing.reject(error); }),
      readableMark, readableSize);

    setBackpressure(transform, true);
    const start = transformer.start;
    startPromise.resolve(start === undefined ? undefined : Reflect.apply(start, transformer, [c.public]));
  };
  const setBackpressure = (transform, backpressure) => {
    if (transform.change !== undefined) transform.change.resolve();
    transform.change = deferred();
    transform.backpressure = backpressure;
  };
  const unblock = (transform) => { if (transform.backpressure) setBackpressure(transform, false); };
  const errorTransformWrites = (transform, error) => {
    transform.controller.transformAlgorithm = transform.controller.flushAlgorithm = undefined;
    errorWritable(transform.sink.controller, error);
    unblock(transform);
  };
  const errorTransform = (transform, error) => {
    transform.source.controller.error(error);
    errorTransformWrites(transform, error);
  };
  const enqueueTransformed = (c, chunk) => {
    const transform = c.transform;
    const readable = transform.source.controller;
    if (!canCloseOrEnqueue(readable)) throw typeError('The readable side is closed');
    try {
      readable.enqueue(chunk);
    } catch (error) {
      errorTransformWrites(transform, error);
      throw transform.source.storedError;
    }
    const backpressure = !shouldPull(readable);
    if (backpressure !== transform.backpressure) setBackpressure(transform, true);
  };

  class TransformStream {
    constructor(transformer = undefined, writableStrategy = undefined, readableStrategy = undefined) {
      const given = transformer === undefined || transformer === null ? {} : transformer;
      const writable = dictionary(writableStrategy);
      const readable = dictionary(readableStrategy);
      if (given.readableType !== undefined || given.writableType !== undefined) throw new RangeError('Unknown type');
      setUpTransform(this, given, writable, readable);
    }
    get readable() { return of(this, 'TransformStream').readable; }
    get writable() { return of(this, 'TransformStream').writable; }
  }

  class TransformStreamDefaultController {
    constructor(key) { if (key !== INTERNAL) throw typeError('Illegal constructor'); }
    get desiredSize() { return desiredSize(of(this, 'TransformStreamDefaultController').transform.source.controller); }
    enqueue(chunk = undefined) { enqueueTransformed(of(this, 'TransformStreamDefaultController'), chunk); }
    error(reason = undefined) { errorTransform(of(this, 'TransformStreamDefaultController').transform, reason); }
    terminate() {
      const { transform } = of(this, 'TransformStreamDefaultController');
      const readable = transform.source.controller;
      if (canCloseOrEnqueue(readable)) readable.close();
      errorTransformWrites(transform, typeError('The transform was terminated'));
    }
  }

  // ---- strategies ----

  const strategy = (name, size) => {
    const marks = new WeakMap();
    const mark = (object) => {
      if (!marks.has(object)) throw typeError('Illegal invocation');
      return marks.get(object);
    };
    const made = {
      [name]: class {
        constructor(init) {
          if (init === null || typeof init !== 'object') throw typeError('Expected an object');
          if (init.highWaterMark === undefined) throw typeError('highWaterMark is required');
          marks.set(this, Number(init.highWaterMark));
        }
        get highWaterMark() { return mark(this); }
        get size() { mark(this); return size; }
      },
    }[name];
    return made;
  };
  const CountQueuingStrategy = strategy('CountQueuingStrategy', Object.defineProperty(() => 1, 'name', { value: 'size' }));
  const ByteLengthQueuingStrategy = strategy('ByteLengthQueuingStrategy', ((size) => size)(({ size(chunk) { return chunk.byteLength; } }).size));

  // ---- encoding streams ----

  class TextEncoderStream {
    #stream;
    constructor() {
      const encoder = new global.TextEncoder();
      let high = '';
      this.#stream = new TransformStream({
        transform(chunk, controller) {
          let text = high + `${chunk}`;
          high = '';
          const last = text.charCodeAt(text.length - 1);
          if (last >= 0xd800 && last < 0xdc00) { high = text.slice(-1); text = text.slice(0, -1); }
          if (text) controller.enqueue(encoder.encode(text));
        },
        flush(controller) { if (high) controller.enqueue(encoder.encode('\ufffd')); },
      });
    }
    get encoding() { return 'utf-8'; }
    get readable() { return this.#stream.readable; }
    get writable() { return this.#stream.writable; }
  }

  class TextDecoderStream {
    #stream;
    #decoder;
    constructor(label = 'utf-8', options = {}) {
      const decoder = this.#decoder = new global.TextDecoder(label, options);
      const emit = (controller, text) => { if (text) controller.enqueue(text); };
      this.#stream = new TransformStream({
        transform(chunk, controller) { emit(controller, decoder.decode(chunk, { stream: true })); },
        flush(controller) { emit(controller, decoder.decode()); },
      });
    }
    get encoding() { return this.#decoder.encoding; }
    get fatal() { return this.#decoder.fatal; }
    get ignoreBOM() { return this.#decoder.ignoreBOM; }
    get readable() { return this.#stream.readable; }
    get writable() { return this.#stream.writable; }
  }

  for (const made of [
    ReadableStream, ReadableStreamDefaultReader, ReadableStreamBYOBReader, ReadableStreamDefaultController,
    ReadableByteStreamController, ReadableStreamBYOBRequest, WritableStream, WritableStreamDefaultWriter,
    WritableStreamDefaultController, TransformStream, TransformStreamDefaultController,
    CountQueuingStrategy, ByteLengthQueuingStrategy, TextEncoderStream, TextDecoderStream,
  ]) {
    for (const name of Object.getOwnPropertyNames(made.prototype)) {
      if (name === 'constructor') continue;
      Object.defineProperty(made.prototype, name, { enumerable: true });
    }
    Object.defineProperty(made.prototype, Symbol.toStringTag, { value: made.name, configurable: true });
    Object.defineProperty(global, made.name, { value: made, writable: true, configurable: true });
  }

  // blob bodies as streams
  if (global.Blob && !('stream' in global.Blob.prototype)) {
    Object.defineProperty(global.Blob.prototype, 'stream', {
      value: function stream() {
        const blob = this;
        return new ReadableStream({
          type: 'bytes',
          async pull(controller) {
            const bytes = new Uint8Array(await blob.arrayBuffer());
            if (bytes.byteLength) controller.enqueue(bytes);
            controller.close();
          },
        });
      },
      writable: true, configurable: true,
    });
  }
})();
