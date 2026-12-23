import test from 'node:test';
import assert from 'node:assert/strict';
import {compactEditingResult} from './compact.js';
import {contextNextCalls} from './workflow.js';

test('compact editing packet keeps source once, direct opens and full diagnostics action',()=>{
 const current={role:'current',kind:'function',graph_symbol:'urn:example:run',path:'a.rs',line:1,source:{state:'current',text:'fn run() {}'},concept_details:{members:Array(100).fill({verbose:'lattice data unrelated to code traversal'})}};
 const original={content:[{type:'text',text:'repeated diagnostics'}],structuredContent:{ok:true,repo_root:'/repo',tool_family:'nav',envelope_summary:{summary:'same'},ui_hints:{},action_palette:{},envelope:{kind:'nav',summary:'at run',entities:[current,{...current,role:'result',index:0}],warnings:['lattice stale: unrelated'],meta:{navigation_mode:'graph',action:'goto',session:{id:'test'}}},next_calls:[]}};
 const compact=compactEditingResult(original,{scope:{kind:'goto',needle:'urn:example:run',session:'test'}});
 assert.ok(JSON.stringify(compact).length < JSON.stringify(original).length/3);
 assert.equal(compact.structuredContent.envelope.entities.length,1);
 assert.equal(compact.structuredContent.envelope.entities[0].source.text,'fn run() {}');
 assert.equal(compact.structuredContent.envelope.entities[0].open.arguments.needle,'urn:example:run');
 assert.equal(compact.structuredContent.envelope.meta.session.id,'test');
 assert.equal(compact.structuredContent.diagnostics.arguments.full,true);
 assert.equal(compactEditingResult(original,{full:true}),original);
 assert.equal(compactEditingResult({...original,structuredContent:{...original.structuredContent,ok:false}}).structuredContent.ok,false);
});

test('context opens a grounded definition without guessed URNs or global fuzzy names',()=>{
 const calls=contextNextCalls({entities:[{files_to_read:[{path:'src/a.rs',symbols:[{name:'run',kind:'function',line:42}]}]}]}, {repoRoot:'/repo',session:'agent-a'});
 assert.deepEqual(calls[0].arguments,{repo_root:'/repo',session:'agent-a',kind:'goto',needle:'definition:src/a.rs#42'});
});

test('same-line context opens a named declaration or lists indistinguishable definitions', () => {
  const files = [
    {path: 'index.js', symbols: [
      {name: 'second', kind: 'variable', line: 3, anchor_selection: 'named'},
      {name: 'owner', kind: 'function', line: 3, anchor_selection: 'named'},
    ]},
    {path: 'view.html', symbols: [{name: 'span', line: 1, anchor_selection: 'inventory'}]},
  ];
  const calls = contextNextCalls({entities: [{files_to_read: files}]}, {repoRoot: '/repo'});
  assert.deepEqual(calls.map(c => [c.arguments.kind, c.arguments.needle]), [
    ['goto', 'definition:index.js#3:second'], ['symbols-in', 'view.html'],
  ]);
});

test('compact context respects an explicit file limit in both result representations', () => {
  const files = Array.from({length: 9}, (_, i) => ({path: `src/file-${i}.rs`}));
  const result = {structuredContent: {ok: true, tool_family: 'context',
    envelope: {entities: [{files_to_read: files}]}}};
  for (const [scope, expected] of [[{}, 5], [{limit: 2}, 2], [{limit: 6}, 6], [{limit: 40}, 9]]) {
    const response = compactEditingResult(result, {scope});
    const context = response.structuredContent.envelope.entities[0];
    assert.deepEqual(context.files_to_read.map(f => f.path), files.slice(0, expected).map(f => f.path));
    assert.equal(context.omitted_files, files.length - expected);
    assert.deepEqual(response.content[0].text.split('\n').slice(1), files.slice(0, expected).map(f => '- ' + f.path));
  }
});

test('compact context keeps the encoder identity and cache status, excluding the trace', () => {
  const codec = {requested: 'lejepa', status: 'applied', cache: 'reused', mode: 'fusion',
    files_with_bonus: 1, model: {model_id: 'a'.repeat(64), student: 'b3', width: 64}};
  const context = {selection_policy: {codec: {...codec, model: {...codec.model, fingerprint: 'internal'}},
    candidate_trace: ['not in compact output']}};
  const result = {structuredContent: {ok: true, tool_family: 'context', envelope: {entities: [context]}}};
  const compact = compactEditingResult(result).structuredContent.envelope.entities[0];
  assert.deepEqual(compact.selection_policy, {codec});
  assert.equal(compactEditingResult(result, {full: true}), result);
  context.selection_policy.codec = {requested: 'lejepa', status: 'unavailable', reason: 'sensitive path'};
  const fallback = compactEditingResult(result).structuredContent.envelope.entities[0];
  assert.deepEqual(fallback.selection_policy.codec, {requested: 'lejepa', status: 'unavailable'});
});
