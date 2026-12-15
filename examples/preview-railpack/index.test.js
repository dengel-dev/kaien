const assert = require('node:assert/strict')
const { once } = require('node:events')
const { createServer } = require('node:http')
const test = require('node:test')
const preview = require('./index')
const contract = require('./kaien-preview.json')

const revision = 'a'.repeat(40)
const job = 'b'.repeat(32)

async function start(t, server) {
  server.listen(0, '127.0.0.1')
  await once(server, 'listening')
  t.after(() => server.close())
  return 'http://127.0.0.1:' + server.address().port
}

test('the API and the worker independently prove the same revision and job', async t => {
  const worker = await start(t, preview('worker', revision))
  const api = await start(t, preview('api', revision, worker))
  const result = worker + '/result/' + job
  assert.deepEqual(await (await fetch(api + contract.route)).json(), { revision })
  assert.deepEqual(await (await fetch(result)).json(), { revision, job, processed: false })
  for (const url of [api + contract.jobs + '/' + job, result]) {
    const response = await fetch(url)
    assert.equal(response.status, 200)
    assert.deepEqual(await response.json(), { revision, job, processed: true })
  }
  for (const url of [worker + '/version', api + '/result/' + job, api + '/jobs/abc',
                     api + '/jobs/' + job + '?extra', worker + '/enqueue/' + job]) {
    assert.equal((await fetch(url)).status, 404)
  }
  assert.equal((await fetch(api + '/enqueue/' + job, { method: 'POST' })).status, 404)
})

test('the API rejects stale, mismatched and unprocessed evidence', async t => {
  const wrong = await start(t, preview('worker', 'c'.repeat(40)))
  const targets = [wrong]
  for (const patch of [{ job: 'd'.repeat(32) }, { processed: false }, { revision: 'e'.repeat(40) }]) {
    targets.push(await start(t, createServer((req, res) => {
      res.statusCode = req.method === 'POST' ? 202 : 200
      res.end(JSON.stringify(req.method === 'POST' ? { revision } : { revision, job, processed: true, ...patch }))
    })))
  }
  for (const worker of targets) {
    const api = await start(t, preview('api', revision, worker))
    const response = await fetch(api + '/jobs/' + job)
    assert.equal(response.status, 503)
    assert.deepEqual(await response.json(), { revision })
  }
})

test('worker history is bounded and repeated submissions are idempotent', async t => {
  const worker = await start(t, preview('worker', revision))
  const submit = async id => {
    const response = await fetch(worker + '/enqueue/' + id, { method: 'POST' })
    assert.equal(response.status, 202)
    await response.json()
  }
  const processed = async () => (await (await fetch(worker + '/result/' + job)).json()).processed
  await submit(job)
  await submit(job)
  for (let i = 0; i < 31; i++) await submit(i.toString(16).padStart(32, '0'))
  assert.equal(await processed(), true)
  await submit('f'.repeat(32))
  assert.equal(await processed(), false)
})

test('unknown roles and malformed revisions fail before listening', () => {
  assert.throws(() => preview('unknown', revision), /KAIEN_ROLE/)
  assert.throws(() => preview('worker', 'main'), /kaien-revision/)
})
