// Use a disposable edit for status checks. Only commit a verified Alpha update.
import { readFile } from 'node:fs/promises';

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

const edit = base + '/' + (await request('POST', base, {})).id;
let committed = false;
try {
  const path = edit + '/tracks/alpha';
  const track = await request('GET', path);
  const current = track.releases ?? [];
  console.log(track.track, current.map(r => [r.status, r.versionCodes]));
  if (ASSET) {
    if (track.track !== 'alpha' || current.length !== 1 || current[0].status !== 'completed') {
      throw new Error('Expected one completed Alpha release');
    }
    if (!NOTES?.trim() || NOTES.length > 500) throw new Error('Supply 1–500 characters of release notes');
    const { defaultLanguage } = await request('GET', edit + '/details');
    const bundle = await request('POST', '/upload' + edit + '/bundles?uploadType=media', await readFile('play.aab'));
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
    console.log('Submitted Alpha version code', bundle.versionCode);
  }
} finally {
  if (!committed) await request('DELETE', edit).catch(error => console.warn(error.message));
}
