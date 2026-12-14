// Use a disposable edit for status checks. Only commit a verified Alpha update.
import { createHash } from 'node:crypto';
import { writeFile, readFile } from 'node:fs/promises';

const { PLAY_TOKEN, NOTES, ASSET } = process.env;
const base = '/androidpublisher/v3/applications/day.killjoy/edits';
async function request(method, path, data) {
  const upload = Buffer.isBuffer(data);
  const response = await fetch('https://androidpublisher.googleapis.com' + path, {
    method,
    redirect: 'error',
    headers: {
      Authorization: 'Bearer ' + PLAY_TOKEN,
      'Content-Type': upload ? 'application/octet-stream' : 'application/json',
    },
    body: upload ? data : JSON.stringify(data),
  });
  if (!response.ok) {
    const error = await response.json().catch(() => ({}));
    throw new Error(method + ' ' + response.status + ' ' + error.error?.message);
  }
  if (method !== 'DELETE') return response.json();
}

async function report(track) {
  await writeFile('play.json', JSON.stringify({
    track: track.track,
    releases: track.releases?.map(({ status, versionCodes }) => ({ status, versionCodes })),
  }));
}

const edit = base + '/' + (await request('POST', base, {})).id;
let committed = false;
try {
  const path = edit + '/tracks/alpha';
  const track = await request('GET', path);
  const current = track.releases ?? [];
  console.log(track.track, current.map(r => [r.status, r.versionCodes]));
  await report(track);
  if (ASSET) {
    if (track.track !== 'alpha' || current.length !== 1 || current[0].status !== 'completed') {
      throw new Error('Expected one completed Alpha release');
    }
    if (!NOTES?.trim() || NOTES.length > 500) throw new Error('Supply 1–500 characters of release notes');
    const expected = Number(process.env.VERSION_CODE);
    const bytes = await readFile('play.aab');
    const hash = createHash('sha256').update(bytes).digest('hex');
    const { bundles = [] } = await request('GET', edit + '/bundles');
    const existing = bundles.find(b => b.versionCode === expected);
    if (existing && existing.sha256 !== hash) throw new Error('Version already has different bytes');
    if (existing && current[0].versionCodes.includes(String(expected))) {
      console.log('Already on Alpha', expected);
    } else {
      const { defaultLanguage } = await request('GET', edit + '/details');
      const bundle = existing ?? await request('POST', '/upload' + edit + '/bundles?uploadType=media', bytes);
      if (bundle.versionCode !== expected || bundle.sha256 !== hash) throw new Error('Unexpected Play bundle');
      if (!current[0].versionCodes.every(code => bundle.versionCode > Number(code))) {
        throw new Error('Expected a newer bundle');
      }
      const release = {
        versionCodes: [String(bundle.versionCode)],
        status: 'completed',
        releaseNotes: [{ language: defaultLanguage, text: NOTES }],
      };
      await request('PUT', path, { track: 'alpha', releases: [release] });
      await request('POST', edit + ':commit');
      committed = true;
      const check = base + '/' + (await request('POST', base, {})).id;
      try {
        const live = await request('GET', check + '/tracks/alpha');
        await report(live);
        if (!live.releases?.some(r => r.status === 'completed' && r.versionCodes.includes(String(expected)))) {
          throw new Error('Alpha readback did not match');
        }
      } finally {
        await request('DELETE', check);
      }
      console.log('Verified Alpha version code', bundle.versionCode);
    }
  }
} finally {
  if (!committed) await request('DELETE', edit).catch(error => console.warn(error.message));
}
