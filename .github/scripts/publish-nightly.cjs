const { createHash } = require('node:crypto')
const { readFileSync } = require('node:fs')
const { join } = require('node:path')

const tag = 'nightly'
const asset = 'gravecord-aarch64-macos.zip'

async function lookup(request) {
  try {
    return (await request).data
  } catch (error) {
    if (error.status !== 404) throw error
    return null
  }
}

module.exports = async function publish({ github, context }) {
  const { repo, sha } = context
  const { repos, git } = github.rest
  const dist = join(process.env.GRAVECORD_DIST_DIR, 'nightly', 'macos')
  const version = readFileSync(join(dist, 'version.txt'), 'utf8').trim()
  const zip = readFileSync(join(dist, asset))
  if (!/^\d+\.\d+\.\d+-nightly\.\d{12}$/.test(version) || !zip.length) {
    throw new Error('Expected a stamped macOS nightly version and a nonempty ZIP')
  }
  const digest = createHash('sha256').update(zip).digest('hex')
  const ref = `tags/${tag}`
  const previous = await lookup(repos.getReleaseByTag({ ...repo, tag }))
  const previousSha = (await lookup(git.getRef({ ...repo, ref })))?.object.sha
  const moveTag = previousSha && previousSha !== sha
  const metadata = {
    ...repo, tag_name: tag, target_commitish: sha, prerelease: true, make_latest: 'false',
    // The updater reads the version from the release name for this fixed tag.
    name: version,
    body: [
      'Rolling nightly for macOS on Apple Silicon. Choose **Nightly** in the app to follow these builds.',
      '',
      `- Version \`${version}\``,
      `- Built from commit \`${sha}\``,
      `- SHA-256 of \`${asset}\` is \`${digest}\``,
      ...(previous && moveTag ? [
        '',
        `[Changes since the previous nightly](https://github.com/${repo.owner}/${repo.repo}/compare/${previousSha}...${sha})`,
      ] : []),
    ].join('\n'),
  }

  const release = previous ?? (await repos.createRelease({ ...metadata, draft: true })).data
  const target = { ...repo, release_id: release.id }
  const old = release.assets.find(a => a.name === asset)
  const rename = (id, name) => repos.updateReleaseAsset({ ...repo, asset_id: id, name })
  const remove = id => repos.deleteReleaseAsset({ ...repo, asset_id: id })
  const setTag = sha => git.updateRef({ ...repo, ref, sha, force: true })

  // Stage the upload before swapping names so a failed upload leaves the last build available.
  let uploaded
  let renamedOld = false
  let movedTag = false
  try {
    uploaded = (await repos.uploadReleaseAsset({
      ...target, name: old ? `${asset}.incoming-${context.runId}` : asset,
      headers: { 'content-type': 'application/zip', 'content-length': zip.length },
      data: zip,
    })).data
    if (uploaded.digest !== `sha256:${digest}` || uploaded.size !== zip.length) {
      throw new Error('GitHub returned a different digest or size for the nightly ZIP')
    }
    if (old) {
      await rename(old.id, `${asset}.previous-${old.id}`)
      renamedOld = true
      await rename(uploaded.id, asset)
    }
    // target_commitish creates a missing tag but never moves an existing one.
    if (moveTag) {
      await setTag(sha)
      movedTag = true
    }
    await repos.updateRelease({ ...target, ...metadata, draft: false })
  } catch (error) {
    if (uploaded) await remove(uploaded.id)
    if (renamedOld) await rename(old.id, asset)
    if (movedTag) await setTag(previousSha)
    if (!previous) await repos.deleteRelease(target)
    throw error
  }

  if (old) await remove(old.id)
}
