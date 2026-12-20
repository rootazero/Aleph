import assert from 'node:assert/strict';
import { setTimeout as delay } from 'node:timers/promises';
import { normalizeFrame } from '../lib/ws.mjs';

const [address, roundsText, boardSizeText, personaMode, priorTeam, priorTask, priorPersona] = process.argv.slice(2);
const rounds = Number(roundsText);
const boardSize = Number(boardSizeText);
const socket = new WebSocket(address);
const events = [];
const replies = new Map();
let nextId = 0;

socket.addEventListener('message', ({ data }) => {
  const frame = JSON.parse(data);
  if (replies.has(frame.id)) replies.get(frame.id)(frame);
  else events.push(normalizeFrame(frame));
});
await new Promise((resolve, reject) => {
  socket.addEventListener('open', resolve, { once: true });
  socket.addEventListener('error', reject, { once: true });
});
async function request(method, params = {}) {
  const id = ++nextId;
  let timer;
  try {
    return await new Promise((resolve, reject) => {
      replies.set(id, resolve);
      timer = setTimeout(() => reject(Error(`${method} timed out`)), 15_000);
      socket.send(JSON.stringify({ jsonrpc: '2.0', id, method, params }));
    });
  } finally {
    clearTimeout(timer);
    replies.delete(id);
  }
}
async function rpc(method, params) {
  const reply = await request(method, params);
  assert.ok(!reply.error, `${method}: ${JSON.stringify(reply.error)}`);
  return reply.result;
}
async function until(fn) {
  const deadline = performance.now() + 15_000;
  while (performance.now() < deadline) {
    const result = await fn();
    if (result) return result;
    await delay(5);
  }
  throw Error('Expected live event did not arrive');
}

try {
  await rpc('connect', { client_type: 'cli' });
  if (personaMode === 'lifecycle') {
    const settings = async () => (await rpc('capabilities.settings.list')).items;
    const change = async (name, enabled) => {
      const id = `${name}:native`;
      const { revision } = (await settings()).find(row => row.id === id);
      const receipt = await rpc('capabilities.settings.set', { id, enabled, revision });
      assert.equal(receipt.outcome, 'applied');
    };
    await settings();
    if (priorTeam === 'delegate') {
      const { run_id } = await rpc('chat.send', { message: 'QA-DELEGATE hand this one to a helper', channel: 'gui:qa-collaboration' });
      const done = await until(() => events.find(frame => frame.data?.run_id === run_id
        && ['stream.run_complete', 'stream.run_error'].includes(frame.topic)));
      assert.equal(done.topic, 'stream.run_complete', JSON.stringify(done));
      console.log(JSON.stringify({ delegated: true }));
    } else if (priorTeam === 'templates') {
      const create = (rpcMode, template, team_name) => rpcMode
        ? request('teams.create_from_template', { template, team_name, idempotency_key: team_name })
        : request('tools.invoke', { tool_name: 'team_from_template', agent_id: 'main', arguments: { template, team_name } });
      for (const rpcMode of [false, true]) {
        const ok = await create(rpcMode, 'plain', `plain-${rpcMode}`);
        assert.ok(ok.result, JSON.stringify(ok));
        const rejected = await create(rpcMode, 'with-task', `disabled-${rpcMode}`);
        assert.ok(rejected.error, JSON.stringify(rejected));
      }
      const rows = (await rpc('teams.list')).teams;
      assert.deepEqual(rows.map(row => row.name).sort(), ['plain-false', 'plain-true']);
      console.log(JSON.stringify({ checked: true }));
    } else if (priorTeam === 'chat') {
      await change('group_chat', false);
      assert.ok((await request('group_chat.list')).error);
      const { team_id } = await rpc('teams.create', { name: 'Cold team', leader_id: 'main' });
      assert.ok((await request('teams.list_tasks', { team_id })).error);
      assert.ok((await request('tools.invoke', { tool_name: 'team_task_control', agent_id: 'main',
        arguments: { action: 'resume', task_id: 'disabled' } })).error);
      await rpc('teams.chat.send', { team_id, message: '@main hello' });
      await until(async () => (await rpc('teams.chat.history', { team_id })).items.some(
        item => item.kind === 'agent' && item.content === 'QA_COORDINATION_REPLY'));
      await change('group_chat', true);
      console.log(JSON.stringify({ team_id }));
    } else if (priorTeam === 'enable') {
      await change('tasks', true);
      console.log(JSON.stringify({ enabled: true }));
    } else if (priorTeam === 'list') {
      const { tasks } = await rpc('teams.list_tasks', { team_id: priorTask });
      assert.equal(tasks.length, 0);
      console.log(JSON.stringify({ empty: true }));
    } else if (priorTeam === 'start') {
      const { task } = await rpc('teams.create_task', { team_id: priorTask, subject: 'Persistent', description: 'QA' });
      console.log(JSON.stringify({ task_id: task.id }));
    } else if (priorTeam === 'stop') {
      await change('tasks', false);
      await change('teams', false);
      assert.ok((await request('teams.list')).error);
      const round = await rpc('group_chat.start', {
        personas: [{ type: 'preset', value: 'reviewer' }], initial_message: 'QA round',
      });
      assert.ok(round.messages.some(message => JSON.stringify(message).includes('QA_COORDINATION_REPLY')));
      await change('group_chat', false);
      assert.ok((await request('group_chat.list')).error);
      await change('group_chat', true);
      assert.ok(!(await rpc('group_chat.list')).sessions.some(session => session.session_id === round.session_id));
      console.log(JSON.stringify({ round: round.session_id }));
    } else if (priorTeam === 'restart') {
      await change('teams', true);
      await change('tasks', true);
      const { tasks } = await rpc('teams.list_tasks', { team_id: priorTask });
      assert.equal(tasks[0].status, 'paused');
      console.log(JSON.stringify({ task_id: tasks[0].id }));
    } else if (priorTeam === 'resume') {
      assert.equal((await rpc('teams.task.resume', { task_id: priorTask })).status, 'pending');
      console.log(JSON.stringify({ resumed: true }));
    } else console.log(JSON.stringify({ standby: true }));
  } else if (personaMode === 'unavailable') {
    for (const action of ['start', 'continue', 'mention', 'history', 'list', 'end']) {
      const response = await request(`group_chat.${action}`);
      assert.equal(response.error?.code, -32603);
      assert.match(response.error.message, /no group-chat runtime is configured/);
    }
    console.log(JSON.stringify({ unavailable_methods: 6 }));
  } else if (priorTeam && priorTask) {
    const { tasks } = await rpc('teams.list_tasks', { team_id: priorTeam });
    assert.equal(tasks.length, boardSize);
    assert.ok(tasks.some(task => task.id === priorTask && task.status === 'pending' && task.metadata.seed === 0));
    const history = await rpc('teams.chat.history', { team_id: priorTeam });
    const memberReplies = history.items.filter(item => item.kind === 'agent' && item.content === 'QA_COORDINATION_REPLY').length;
    assert.equal(memberReplies, rounds + 2);
    assert.ok(!(await rpc('group_chat.list')).sessions.some(session => session.session_id === priorPersona));
    console.log(JSON.stringify({ reopened: true, team_id: priorTeam, task_id: priorTask,
      board_rows: tasks.length, member_replies: memberReplies }));
  } else {
    const { team_id } = await rpc('teams.create', { name: 'Coordination QA', leader_id: 'main' });
    const taskIds = [];
    for (let i = 0; i < boardSize; i++) {
      const { task } = await rpc('teams.create_task', {
        team_id, subject: `Task ${i}`, description: 'A'.repeat(256), metadata: { seed: i },
      });
      assert.equal(typeof task?.id, 'string');
      taskIds.push(task.id);
    }
    const task_id = taskIds[0];
    const controls = [];
    const boards = [];
    const fanout = [];
    let memberReplies = 0;
    for (let i = 0; i < rounds + 2; i++) {
      const eventStart = events.length;
      let start = performance.now();
      assert.deepEqual(await rpc('teams.task.pause', { task_id }), { status: 'paused' });
      assert.deepEqual(await rpc('teams.task.resume', { task_id }), { status: 'pending' });
      if (i >= 2) controls.push(performance.now() - start);
      await until(() => events.slice(eventStart).some(frame => frame.topic === `team.${team_id}.task.updated`
        && frame.data?.task_id === task_id && frame.data.status === 'pending'));
      assert.equal(events.slice(eventStart).filter(frame => frame.topic === `team.${team_id}.task.paused`
        && frame.data?.task_id === task_id).length, 1);

      start = performance.now();
      const { tasks } = await rpc('teams.list_tasks', { team_id });
      if (i >= 2) boards.push(performance.now() - start);
      assert.equal(tasks.length, boardSize);
      assert.ok(tasks.some(task => task.id === task_id && task.status === 'pending' && task.metadata.seed === 0));

      const chatEventStart = events.length;
      start = performance.now();
      const sent = await rpc('teams.chat.send', { team_id, message: `@main QA coordination turn ${i}` });
      assert.ok(sent.run_id && sent.observed === false);
      await until(() => events.slice(chatEventStart).find(frame => frame.topic === `team.${team_id}.message`
        && JSON.stringify(frame.data).includes('QA_COORDINATION_REPLY')));
      if (i >= 2) fanout.push(performance.now() - start);
      memberReplies = await until(async () => {
        const history = await rpc('teams.chat.history', { team_id });
        const count = history.items.filter(item => item.kind === 'agent' && item.content === 'QA_COORDINATION_REPLY').length;
        return count > i ? count : undefined;
      });
      assert.equal(memberReplies, i + 1);
    }
    const invoke = action => rpc('tools.invoke', { tool_name: 'team_task_control', arguments: { action, task_id }, agent_id: 'main' });
    const duplicatePauseStart = events.length;
    assert.equal((await invoke('pause')).result.status, 'paused');
    assert.deepEqual(await rpc('teams.task.pause', { task_id }), { status: 'paused' });
    assert.deepEqual(await rpc('teams.task.resume', { task_id }), { status: 'pending' });
    await until(() => events.slice(duplicatePauseStart).some(frame => frame.topic === `team.${team_id}.task.updated`
      && frame.data?.task_id === task_id && frame.data.status === 'pending'));
    assert.equal(events.slice(duplicatePauseStart).filter(frame => frame.topic === `team.${team_id}.task.paused`
      && frame.data?.task_id === task_id).length, 1);
    assert.deepEqual(await rpc('teams.task.pause', { task_id }), { status: 'paused' });
    assert.equal((await invoke('resume')).result.status, 'pending');
    const invalid = await request('teams.task.resume', { task_id });
    assert.equal(invalid.error?.code, -32602);
    const missingId = { task_id: '00000000-0000-0000-0000-000000000000' };
    const absentPause = await request('teams.task.pause', missingId);
    const absentResume = await request('teams.task.resume', missingId);
    assert.ok(absentPause.error?.message.includes('not found'));
    assert.deepEqual(absentPause.error, absentResume.error);
    let persona;
    if (personaMode === 'enabled') {
      const roundtable = await rpc('group_chat.start', {
        personas: [{ type: 'preset', value: 'reviewer' }], initial_message: 'First QA round',
      });
      const { session_id } = roundtable;
      assert.ok(roundtable.messages.some(message => JSON.stringify(message).includes('QA_COORDINATION_REPLY')));
      await rpc('group_chat.continue', { session_id, message: 'Second QA round' });
      await rpc('group_chat.mention', { session_id, message: '@reviewer Third QA round', targets: ['reviewer'] });
      const history = await rpc('group_chat.history', { session_id });
      assert.equal(history.current_round, 3);
      assert.equal(history.history.filter(row => row.content === 'QA_COORDINATION_REPLY').length, 3);
      assert.ok((await rpc('group_chat.list')).sessions.some(session => session.session_id === session_id));
      await rpc('group_chat.end', { session_id });
      assert.ok(!(await rpc('group_chat.list')).sessions.some(session => session.session_id === session_id));
      persona = { session_id, rounds: history.current_round };
    }
    console.log(JSON.stringify({ team_id, task_id, persona, controls, boards, fanout, board_rows: boardSize,
      manual_control_round_trips: rounds + 4, member_replies: memberReplies, rpc_requests: nextId }));
  }
} finally {
  socket.close();
}
