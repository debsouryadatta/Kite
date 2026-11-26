// Typed errors: every failure the bridge sees has a short machine code and a human message.

export class KiteError extends Error {
  constructor(code, message) {
    super(message);
    this.code = code;
  }
}

export function fail(code, message) {
  throw new KiteError(code, message);
}

export function errorMessage(e) {
  return String((e && e.message) || e || 'unknown error');
}

/** Resolve with `promise`, or reject with a `timeout` KiteError after `ms`. */
export function withTimeout(promise, ms, what = 'the browser action') {
  let timer;
  const t = new Promise((_, reject) => {
    timer = setTimeout(() => reject(new KiteError('timeout', `${what} took longer than ${ms} ms`)), ms);
  });
  return Promise.race([promise, t]).finally(() => clearTimeout(timer));
}

export const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
