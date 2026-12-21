# Vercel migration template qualification

Date: 2026-12-21 (UTC)

Environment: disposable OVH Debian 12.15 x86_64, Docker 20.10.24/API 1.41.
Controller source tree: `4eadc68fad616d4f1a8d5af8181ed53b2543eb30`
(the landed 0.16 follow-up candidate 95dd3947). Native Linux binary
SHA-256: `57c918a1efc0443fe980b928c2f1d21385ceba43e82a6993677c020eb64ed2fe`.
The framework fixtures used explicit upstream base image pins and
package-lock.json with npm ci. Tested initial source tree:
`6e5b858a3274317745034a324c49ebf17e11b5cc`.
SvelteKit correction tree:
`93a241199bc02569492b9946786a1957027efe7a`.

Run `scripts/accept-vercel.py /absolute/path/to/kaien --only astro --only web
--only next --only sveltekit` on an isolated Linux Docker host with the
dedicated BuildKit worker. The acceptance runner SHA-256 was
`b1f19b786c5a5c7ad34450e4cff30d87c3b93ac49c4cbee946e23e04365b41e2`.

| Fixture | Reviewed fixture commit | Running image ID |
| --- | --- | --- |
| Astro 7.5.3 | `4ec2380381df79ecccee85c4ff8fa66ad16f59ec` | `sha256:eddc5bb8ce9f27abd824b6811e9c0f780fa193a5748938a815f4ab24e4035c56` |
| Vite 7.3.8 workspace app | `fa6eed9011ca0384914bc643a1eaad9e21e1e345` | `sha256:3d486f5effe83cf8c8f10fe114ffc4851c67d1a48b019d0e4aea5dd8b5f992cc` |
| Next.js 16.5.3 | `0179f9defa734e67b1860ea0e828e09e6dc4ff71` | `sha256:478e37979ae55056ff8f7999dd58f33d2542d6b3703c20805a72416019eef823` |
| SvelteKit 3.5.3 | `1708e0c03acc8d28c31a490a790706c089ab7b85` | `sha256:08bbbe520a88c90c159cc80b885418622ce528134d006633860a48f698e8dbd9` |

For each selected fixture the controller planned the exact revision,
rejected a wrong plan hash, created the reviewed private preview, and
replayed the request without creating duplicates. The actual container
image matched the preview identity and had no published host port.
Anonymous preview access returned 401. Authorized access served the
expected native page and asset, translated redirect and rewrite, and
the noindex header. The Next.js fixture verified the runtime greeting
and parameterized route. Destroying the preview revoked access (404)
and removed the preview container.

Initial SvelteKit 3 execution exposed a breaking configuration change:
svelte.config.js is unsupported. Moving adapter configuration into Vite's
sveltekit plugin resolved the build failure. The corrected live migration
passed. The offline analyzer also passed all six existing fixture reports,
including the unsupported-project block.

Dependency audit: Next, Vite and upgraded SvelteKit locks reported zero
findings in the public npm production dependency audit. Upgraded Astro
reported four moderate transitive findings with no high or critical
findings. Review current advisories before deploying. Nuxt remains an
existing migration fixture outside this verified catalog; the current
build dependency chain has a high-severity tar advisory with no compatible
patched release at qualification time.

These tests qualify the specified private preview workflow. Production
promotion and unsupported Vercel integrations require their own review.

OVH confirmed the single-use VM was absent at 23:19:27 UTC.
