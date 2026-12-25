import { spawn } from 'node:child_process';
import { fileURLToPath } from 'node:url';

const BIN_PATH = fileURLToPath(new URL('./bin/cuenib.exe', import.meta.url));
const WRITE_TOOLS = new Set(['memory_write', 'memory_forget', 'memory_restore']);
const ALLOWED_ENV_KEYS = new Set([
  'SYSTEMROOT',
  'WINDIR',
  'COMSPEC',
  'PATH',
  'PATHEXT',
  'TEMP',
  'TMP',
  'USERPROFILE',
  'HOME',
  'HOMEDRIVE',
  'HOMEPATH',
  'SYSTEMDRIVE',
  'USERNAME',
  'OS',
  'NUMBER_OF_PROCESSORS',
  'PROCESSOR_ARCHITECTURE',
]);

const activeProcesses = new Set();
/** @type {{ binPath?: string, env?: NodeJS.ProcessEnv, timeoutMs?: number, spawn?: typeof spawn, exchangeWrapper?: Function } | null} */
let testOptions = null;

/**
 * Configure isolated test overrides on this module instance without attaching
 * any custom property to the Cordis `ctx` object. Never called in production.
 * @param {{ binPath?: string, env?: NodeJS.ProcessEnv, timeoutMs?: number, spawn?: typeof spawn, exchangeWrapper?: Function } | null} opts
 */
export function setTestOptions(opts) {
  testOptions = opts ?? null;
}

/**
 * Create a protocol error preserving the machine-readable `code`.
 * @param {string} code
 * @param {string} message
 */
export function makeCuenibError(code, message) {
  const err = new Error(`${code}: ${message}`);
  err.code = code;
  return err;
}

/**
 * Build a clean child environment that never forwards host secrets or DSH_HOME.
 * @param {NodeJS.ProcessEnv} [baseEnv]
 * @returns {Record<string, string>}
 */
export function buildCleanEnv(baseEnv = process.env) {
  const clean = {};
  for (const [k, v] of Object.entries(baseEnv)) {
    if (v === undefined) continue;
    if (ALLOWED_ENV_KEYS.has(k.toUpperCase())) {
      clean[k] = v;
    }
  }
  return clean;
}

/**
 * Kill any in-flight `cuenib.exe dsh` child processes owned by this module.
 */
export function disposeActiveProcesses() {
  for (const child of activeProcesses) {
    try {
      child.kill('SIGKILL');
    } catch {
      // Ignore already-exited child.
    }
  }
  activeProcesses.clear();
}

/**
 * Exchange exactly one private protocol v1 request with a fresh short-lived
 * `cuenib.exe dsh` subprocess.
 * @param {object} request
 * @param {AbortSignal} [signal]
 * @param {{ binPath?: string, env?: NodeJS.ProcessEnv, timeoutMs?: number, spawn?: typeof spawn }} [options]
 * @returns {Promise<unknown>}
 */
function exchangeDirect(request, signal, options = {}) {
  const isWriteInvoke =
    request?.op === 'invoke' && WRITE_TOOLS.has(request?.request?.tool);

  if (signal?.aborted) {
    return Promise.reject(makeCuenibError('ABORTED', 'operation aborted before dispatch'));
  }

  const binPath = options.binPath ?? BIN_PATH;
  const timeoutMs = options.timeoutMs ?? 30_000;
  const spawnFn = options.spawn ?? spawn;
  const env = buildCleanEnv(options.env ?? process.env);
  const payload = JSON.stringify(request);

  return new Promise((resolve, reject) => {
    let settled = false;
    let stdinWritten = false;
    let child;
    let stdout = '';
    let stderr = '';

    const finish = (fn) => {
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      if (signal) signal.removeEventListener('abort', onAbort);
      if (child) activeProcesses.delete(child);
      fn();
    };

    const failUncertainOrIo = (code, message) => {
      if (isWriteInvoke && stdinWritten) {
        finish(() =>
          reject(
            makeCuenibError(
              'OUTCOME_UNKNOWN',
              `${message}. Write outcome is unknown; do not retry automatically. Run memory_list and memory_read to verify the current state.`,
            ),
          ),
        );
        return;
      }
      finish(() => reject(makeCuenibError(code, message)));
    };

    const killChild = () => {
      if (!child) return;
      try {
        child.kill('SIGKILL');
      } catch {
        // Ignore already-exited child.
      }
    };

    const onAbort = () => {
      killChild();
      failUncertainOrIo('ABORTED', 'operation aborted');
    };

    const timer = setTimeout(() => {
      killChild();
      failUncertainOrIo('IO_ERROR', `cuenib dsh timed out after ${timeoutMs}ms`);
    }, timeoutMs);

    try {
      child = spawnFn(binPath, ['dsh'], {
        shell: false,
        windowsHide: true,
        stdio: ['pipe', 'pipe', 'pipe'],
        env,
      });
    } catch (err) {
      finish(() =>
        reject(makeCuenibError('IO_ERROR', `failed to spawn cuenib dsh: ${err.message}`)),
      );
      return;
    }

    activeProcesses.add(child);
    if (signal) signal.addEventListener('abort', onAbort, { once: true });

    child.stdout.setEncoding('utf8');
    child.stderr.setEncoding('utf8');
    child.stdout.on('data', (chunk) => {
      stdout += chunk;
    });
    child.stderr.on('data', (chunk) => {
      stderr += chunk;
    });

    child.on('error', (err) => {
      failUncertainOrIo('IO_ERROR', `cuenib dsh process error: ${err.message}`);
    });

    child.stdin.on('error', (err) => {
      if (!settled) {
        failUncertainOrIo('IO_ERROR', `cuenib dsh stdin error: ${err.message}`);
      }
    });

    child.on('close', (code) => {
      if (settled) return;
      if (code !== 0) {
        const detail = stderr.trim() || `exit code ${code}`;
        failUncertainOrIo('IO_ERROR', `cuenib dsh exited abnormally: ${detail}`);
        return;
      }

      const trimmed = stdout.trim();
      if (!trimmed) {
        failUncertainOrIo('IO_ERROR', 'cuenib dsh returned empty response');
        return;
      }

      let parsed;
      try {
        parsed = JSON.parse(trimmed);
      } catch (err) {
        failUncertainOrIo('IO_ERROR', `invalid JSON from cuenib dsh: ${err.message}`);
        return;
      }

      if (!parsed || typeof parsed !== 'object' || typeof parsed.ok !== 'boolean') {
        failUncertainOrIo('IO_ERROR', 'malformed protocol response from cuenib dsh');
        return;
      }

      if (parsed.ok) {
        finish(() => resolve(parsed.value));
      } else {
        const errCode =
          typeof parsed.error?.code === 'string' ? parsed.error.code : 'IO_ERROR';
        const errMsg =
          typeof parsed.error?.message === 'string'
            ? parsed.error.message
            : 'unknown cuenib error';
        finish(() => reject(makeCuenibError(errCode, errMsg)));
      }
    });

    stdinWritten = true;
    child.stdin.end(payload, 'utf8');
  });
}

/**
 * Exchange exactly one private protocol v1 request with a fresh short-lived
 * `cuenib.exe dsh` subprocess.
 * @param {object} request
 * @param {AbortSignal} [signal]
 * @param {{ binPath?: string, env?: NodeJS.ProcessEnv, timeoutMs?: number, spawn?: typeof spawn }} [options]
 * @returns {Promise<unknown>}
 */
export function exchange(request, signal, options = {}) {
  const merged = testOptions ? { ...testOptions, ...options } : options;
  const wrapper = testOptions?.exchangeWrapper;
  if (typeof wrapper === 'function' && options.bypassWrapper !== true) {
    return wrapper(request, signal, (req, sig) =>
      exchangeDirect(req, sig, merged),
    );
  }
  return exchangeDirect(request, signal, merged);
}
