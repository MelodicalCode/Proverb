import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import vm from 'node:vm';
import test from 'node:test';

const source = readFileSync('src/lib/components/ServerPanel.svelte', 'utf8');
function panelFunction(name) {
    const match = new RegExp(`    (?:async )?function ${name}\\(`).exec(source);
    assert.ok(match, name);
    const end = source.indexOf('\n    }', match.index) + '\n    }'.length;
    return source.slice(match.index, end);
}
function panel(names, values) {
    const context = vm.createContext(values);
    vm.runInContext(names.map(panelFunction).join('\n'), context);
    return context;
}

test('simultaneous installs retain independent progress and reject duplicate UI clicks', async () => {
    const pending = {};
    const context = panel(['installServer'], {
        installing: {}, updating: {}, installProgress: {}, alert() {},
        refresh: async () => {},
        api: { installServer: name => new Promise((resolve, reject) => { pending[name] = { resolve, reject }; }) },
    });
    const basalt = context.installServer('Basalt');
    const whisper = context.installServer('Whisper');
    await context.installServer('Basalt');
    pending.Whisper.resolve('Whisper done');
    pending.Basalt.reject(new Error('mock build failure'));
    await Promise.all([basalt, whisper]);
    assert.equal(context.installProgress.Whisper.message, 'Whisper done');
    assert.equal(context.installProgress.Basalt.phase, 'error');
    assert.match(context.installProgress.Basalt.message, /mock build failure/);
    assert.equal(context.installing.Basalt, false);
});

test('STT model fetch requests saved authentication and ignores changed URL results', async () => {
    let resolve;
    let args;
    const context = panel(['fetchSttModels'], {
        sttEndpoint: { url: 'http://localhost:8080/v1', apiKey: '', model: 'chosen' },
        sttModal: true, sttFetching: false, sttFetchStatus: '', sttModels: [],
        api: { listCustomServerModels: (...input) => { args = input; return new Promise(done => { resolve = done; }); } },
    });
    const pending = context.fetchSttModels();
    assert.deepEqual(args, ['http://localhost:8080/v1', null, '__proverb_stt__']);
    context.sttEndpoint.url = 'http://localhost:8081/v1';
    resolve(['stale-model']);
    await pending;
    assert.equal(context.sttModels.length, 0);
    assert.equal(context.sttEndpoint.model, 'chosen');
    assert.equal(context.sttFetching, false);
});

test('fetching custom models does not overwrite the selected speech/custom model', async () => {
    const context = panel(['fetchCustomModels'], {
        customModal: { id: 'mock-id', url: 'http://localhost:8080/v1', apiKey: '', model: 'chosen-model' },
        customFetching: false, customFetchStatus: '', customModalModels: [],
        api: { listCustomServerModels: async () => ['first-model', 'chosen-model'] },
    });
    await context.fetchCustomModels();
    assert.equal(context.customModal.model, 'chosen-model');
    assert.equal(context.customFetching, false);
});

test('cancelled STT draft is replaced by persisted configuration on reopening', async () => {
    const context = panel(['loadSttEndpointConfig', 'openSttModal'], {
        sttEndpoint: { name: 'cancelled', url: 'http://localhost:8081', apiKey: '', model: 'wrong' },
        sttSaved: null, sttModal: false, sttPresetSelected: '', sttModels: [], sttFetchStatus: '',
        api: { getSttEndpoint: async () => ({ name: 'saved', url: 'http://localhost:8080/v1', model: 'saved-model' }) },
    });
    await context.openSttModal();
    assert.equal(context.sttEndpoint.name, 'saved');
    assert.equal(context.sttEndpoint.apiKey, '');
    assert.equal(context.sttEndpoint.model, 'saved-model');
});
