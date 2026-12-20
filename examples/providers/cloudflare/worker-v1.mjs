export default {
  fetch() {
    return new Response('Kaien Cloudflare preview v1\n', {
      headers: { 'content-type': 'text/plain; charset=utf-8', 'x-robots-tag': 'noindex' },
    });
  },
};
