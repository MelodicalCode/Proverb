// Callers receive the original result; only the internal tail recovers so a
// failed write cannot poison subsequent saves.
/** @param {(error: unknown) => void} onError */
export function createSaveQueue(onError) {
    /** @type {Promise<unknown>} */
    let tail = Promise.resolve();
    return {
        /** @template T @param {() => T | PromiseLike<T>} save */
        enqueue(save) {
            const result = tail.then(save);
            tail = result.catch(onError);
            return result;
        },
        idle() { return tail; },
    };
}

// A new generation cancels waits and invalidates already-resumed coroutines.
export function createCanvasTaskScope() {
    let generation = 0;
    let disposed = false;
    /** @type {Map<ReturnType<typeof setTimeout>, () => void>} */
    const waits = new Map();
    /** @param {number} token */
    const current = (token) => !disposed && token === generation;
    function invalidate() {
        generation++;
        for (const [id, resolve] of waits) {
            clearTimeout(id);
            resolve();
        }
        waits.clear();
        return generation;
    }
    return {
        begin: invalidate,
        current,
        /** @param {number} ms @param {number} token @returns {Promise<void>} */
        delay(ms, token) {
            if (!current(token)) return Promise.resolve();
            return new Promise(resolve => {
                const id = setTimeout(() => {
                    waits.delete(id);
                    resolve();
                }, ms);
                waits.set(id, resolve);
            });
        },
        dispose() {
            disposed = true;
            invalidate();
        },
    };
}
