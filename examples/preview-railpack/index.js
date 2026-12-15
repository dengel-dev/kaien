// One image, two processes. The controller adds the revision at build time.
const { readFileSync } = require('node:fs')
const { createServer } = require('node:http')
const { join } = require('node:path')

function preview(role, revision, worker) {
  if (!['api', 'worker'].includes(role)) throw new Error('Invalid KAIEN_ROLE')
  if (!/^[0-9a-f]{40}$/.test(revision)) throw new Error('Invalid kaien-revision')

  const done = new Set()
  return createServer(async (req, res) => {
    function reply(status, values = {}) {
      res.writeHead(status, { 'Content-Type': 'application/json', 'Cache-Control': 'no-store' })
      res.end(JSON.stringify({ revision, ...values }))
    }

    if (role === 'api' && req.method === 'GET' && req.url === '/version') {
      return reply(200)
    }
    const match = /^\/(jobs|enqueue|result)\/([0-9a-f]{32})$/.exec(req.url)
    if (!match) return reply(404)
    const [, action, job] = match
    if (role === 'worker') {
      if (req.method === 'POST' && action === 'enqueue') {
        // Acknowledge only after this worker has recorded the challenge.
        done.add(job)
        if (done.size > 32) done.delete(done.values().next().value)
        return reply(202)
      }
      if (req.method === 'GET' && action === 'result') {
        return reply(200, { job, processed: done.has(job) })
      }
    }
    if (role !== 'api' || req.method !== 'GET' || action !== 'jobs') return reply(404)

    // Bound the entire exchange within the controller's three-second timeout.
    const options = { signal: AbortSignal.timeout(2000), redirect: 'error' }
    try {
      const queued = await fetch(worker + '/enqueue/' + job, { ...options, method: 'POST' })
      if (queued.status !== 202 || (await queued.json()).revision !== revision) return reply(503)
      const response = await fetch(worker + '/result/' + job, options)
      const result = await response.json()
      if (response.status === 200 && result.revision === revision &&
          result.job === job && result.processed === true) {
        return reply(200, { job, processed: true })
      }
    } catch {
      // Return no transport details or upstream payloads to the caller.
    }
    reply(503)
  })
}

if (require.main === module) {
  const role = process.env.KAIEN_ROLE
  const revision = readFileSync(join(__dirname, 'kaien-revision'), 'utf8').trim()
  preview(role, revision, process.env.KAIEN_WORKER).listen(role === 'api' ? 8080 : 8081, '0.0.0.0')
}

module.exports = preview
