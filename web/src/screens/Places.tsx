import { useState } from 'preact/hooks';
import { ApiError } from '../api/client';
import type { PlaceView, PlaceZone, PlaceZoneView } from '../api/types';
import { clock, date, list, relative } from '../lib/format';
import { useLoad, useWatch } from '../state/hooks';
import { api, connection, now, status, webApp, zone } from '../state/store';
import { Confirm, Empty, ErrorState, Fact, Field, Loading, Segmented } from '../ui/common';

const PLACE_SUGGESTIONS = ['Home', 'Office', 'Gym', 'Library', 'School'];
const RADIUS_PRESETS = [50, 100, 200, 500, 1000, 2000];

function formatRadius(meters: number): string {
  return meters >= 1000 ? `${+(meters / 1000).toFixed(1)} km` : `${Math.round(meters)} m`;
}

function zoneSummary(z: PlaceZone): string {
  if (z.kind === 'wifi') return `Wi-Fi “${z.ssid}”`;
  return `${z.lat.toFixed(5)}, ${z.lon.toFixed(5)} · ${formatRadius(z.radius_m)}`;
}

function message(e: unknown): string {
  return e instanceof ApiError ? e.message : String(e);
}

/**
 * Saved places and live context from devices on the account (Android's
 * `PlacesScreen.kt`). A browser has no GPS or Wi-Fi SSID sensor of its own,
 * so it lists and edits places while linked phones/desktops report context.
 */
export function Places() {
  const s = status.value;
  const tz = zone.value;
  const t = now.value;
  const offline = connection.value === 'offline';
  const readOnly = webApp.value;
  const isBrowserDevice = s?.capabilities.platform === 'browser' || s?.capabilities.platform === 'extension';

  const loaded = useLoad(async () => {
    const [placesRes, contextRes] = await Promise.all([
      api.places(),
      api.context().catch(() => null),
    ]);
    return { places: placesRes.places, context: contextRes };
  }, []);

  useWatch((m) => {
    if (m.kind === 'rules' || (m.kind === 'event' && ['core/place', 'core/location', 'core/context'].includes(m.event.type))) {
      loaded.reload();
    }
  });

  const [name, setName] = useState('');
  const [zoneKind, setZoneKind] = useState<'circle' | 'wifi'>('wifi');
  const [ssid, setSsid] = useState('');
  const [lat, setLat] = useState('');
  const [lon, setLon] = useState('');
  const [radiusM, setRadiusM] = useState(200);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const [removing, setRemoving] = useState<{ place: PlaceView; item: PlaceZoneView } | null>(null);

  const addZone = async () => {
    const placeName = name.trim();
    if (!placeName) {
      setError('Enter a place name.');
      return;
    }
    let placeZone: PlaceZone;
    if (zoneKind === 'wifi') {
      const trimmed = ssid.trim();
      if (!trimmed) {
        setError('Enter a Wi-Fi network name.');
        return;
      }
      placeZone = { kind: 'wifi', ssid: trimmed };
    } else {
      const latNum = Number(lat);
      const lonNum = Number(lon);
      if (!Number.isFinite(latNum) || latNum < -90 || latNum > 90) {
        setError('Latitude must be between −90 and 90.');
        return;
      }
      if (!Number.isFinite(lonNum) || lonNum < -180 || lonNum > 180) {
        setError('Longitude must be between −180 and 180.');
        return;
      }
      if (!Number.isFinite(radiusM) || radiusM < 25 || radiusM > 50_000) {
        setError('Radius must be between 25 m and 50 km.');
        return;
      }
      placeZone = { kind: 'circle', lat: latNum, lon: lonNum, radius_m: radiusM };
    }

    setBusy(true);
    setError(null);
    setNotice(null);
    try {
      await api.changePlace({ op: 'add', name: placeName, zone: placeZone });
      setNotice(`Added ${zoneSummary(placeZone)} to ${placeName}.`);
      setSsid('');
      loaded.reload();
    } catch (e) {
      setError(message(e));
    } finally {
      setBusy(false);
    }
  };

  const confirmRemove = async () => {
    if (!removing) return;
    setBusy(true);
    setError(null);
    setNotice(null);
    try {
      await api.changePlace({ op: 'remove', name: removing.place.name, zone: removing.item.zone });
      setNotice(`Requested removal of ${zoneSummary(removing.item.zone)} from ${removing.place.name}.`);
      setRemoving(null);
      loaded.reload();
    } catch (e) {
      setError(message(e));
    } finally {
      setBusy(false);
    }
  };

  const places = loaded.data?.places ?? null;
  const ctxRes = loaded.data?.context ?? null;
  const wifiEntry = ctxRes?.entries.find((e) => e.key === 'network')?.value;
  const focusEntry = ctxRes?.entries.find((e) => e.key === 'focus_mode')?.value;
  const inside = ctxRes?.inside_places ?? [];

  return (
    <div class="page">
      <header class="page-head">
        <div>
          <h1>Places</h1>
          <p>Named areas and Wi-Fi networks that rules can match against.</p>
        </div>
      </header>

      {(isBrowserDevice || readOnly) && (
        <p class="notice" role="note">
          {readOnly
            ? 'Saved places are view-only in this browser. Add or edit places from one of your devices — your phone or computer reports your location and Wi-Fi automatically.'
            : 'This browser doesn’t have location or Wi-Fi sensors of its own. You can manage saved places here while your phone or computer reports your location.'}
        </p>
      )}

      {ctxRes && (
        <section class="section" aria-labelledby="places-now">
          <div class="section-head">
            <h2 id="places-now">Right now</h2>
          </div>
          <Fact
            label="Matched places"
            value={inside.length > 0 ? list(inside) : 'Outside saved places'}
            tone={inside.length > 0 ? 'ink' : undefined}
          />
          <Fact label="Wi-Fi" value={wifiEntry || 'Not reported'} />
          <Fact
            label="Focus mode"
            value={focusEntry === 'dnd' ? 'Do Not Disturb on' : 'Off'}
            tone={focusEntry === 'dnd' ? 'sun' : undefined}
          />
          {ctxRes.locations.length > 0 && (
            <Fact
              label="Last location update"
              value={ctxRes.locations
                .map(
                  (l) =>
                    `${l.device_name ?? l.device.slice(0, 10)} (${relative(l.observed_at, t)})`,
                )
                .join(', ')}
            />
          )}
        </section>
      )}

      {notice && (
        <p class="small" role="status" style={{ marginTop: '16px' }}>
          {notice}
        </p>
      )}
      {error && (
        <p class="error-text" role="alert" style={{ marginTop: '16px' }}>
          {error}
        </p>
      )}

      <section class="section" aria-labelledby="saved-places">
        <div class="section-head">
          <h2 id="saved-places">Saved places</h2>
        </div>
        {loaded.error && !places ? (
          <ErrorState error={loaded.error} retry={loaded.reload} what="places" />
        ) : !places ? (
          <Loading what="Loading places" />
        ) : places.length === 0 ? (
          <Empty title="No places yet">
            <p>
              Add a place with a Wi-Fi network name or a geographic circle (latitude, longitude, and radius). Any rule can
              then apply while at or away from that place.
            </p>
          </Empty>
        ) : (
          <ul class="list">
            {places.map((place) => (
              <li key={place.name}>
                <div class="spread">
                  <div>
                    <strong>{place.name}</strong>
                    <span class="muted small" style={{ marginLeft: '10px' }}>
                      {place.rule_count === 0
                        ? 'No rules yet'
                        : place.rule_count === 1
                          ? '1 rule'
                          : `${place.rule_count} rules`}
                    </span>
                  </div>
                  {place.inside && <span class="tag active">Here now</span>}
                </div>
                <ul class="zone-list">
                  {place.zones.map((zv, idx) => (
                    <li key={idx}>
                      <div>
                        <span class="small num">{zoneSummary(zv.zone)}</span>
                        {zv.matched && (
                          <span class="small" style={{ color: 'var(--ink)', fontWeight: 600, marginLeft: '8px' }}>
                            matched
                          </span>
                        )}
                        {zv.removing_at !== undefined && (
                          <span class="small warn" style={{ marginLeft: '8px' }}>
                            removing {date(zv.removing_at, tz, t)} at {clock(zv.removing_at, tz)}
                          </span>
                        )}
                      </div>
                      {!readOnly && zv.removing_at === undefined && (
                        <button
                          type="button"
                          class="button quiet small"
                          disabled={offline || busy}
                          onClick={() => {
                            setError(null);
                            setRemoving({ place, item: zv });
                          }}
                        >
                          Remove
                        </button>
                      )}
                    </li>
                  ))}
                </ul>
                {!readOnly && (
                  <p style={{ marginTop: '6px' }}>
                    <button
                      type="button"
                      class="link-button small"
                      onClick={() => {
                        setName(place.name);
                        document.getElementById('place-add-form')?.scrollIntoView({ behavior: 'smooth', block: 'nearest' });
                      }}
                    >
                      Add zone to {place.name}
                    </button>
                  </p>
                )}
              </li>
            ))}
          </ul>
        )}
      </section>

      {!readOnly && (
        <section class="section" id="place-add-form" aria-labelledby="add-place-h">
          <div class="section-head">
            <h2 id="add-place-h">Add a place or zone</h2>
          </div>
          <form
            class="stack measure"
            onSubmit={(e) => {
              e.preventDefault();
              void addZone();
            }}
          >
            <Field label="Place name">
              <input
                type="text"
                maxLength={40}
                placeholder="Home, Office, Gym…"
                value={name}
                onInput={(e) => {
                  setName(e.currentTarget.value);
                  setError(null);
                }}
              />
            </Field>
            <div class="chips" aria-label="Suggested names">
              {PLACE_SUGGESTIONS.map((sugg) => (
                <button
                  key={sugg}
                  type="button"
                  class="button small"
                  onClick={() => {
                    setName(sugg);
                    setError(null);
                  }}
                >
                  {sugg}
                </button>
              ))}
            </div>
            <Segmented
              label="Zone type"
              hideLabel={false}
              value={zoneKind}
              options={[
                ['wifi', 'Wi-Fi network'],
                ['circle', 'Geographic area'],
              ]}
              onChange={setZoneKind}
            />
            {zoneKind === 'wifi' ? (
              <Field label="Wi-Fi network name (SSID)">
                <input
                  type="text"
                  maxLength={64}
                  placeholder="OfficeWiFi"
                  value={ssid}
                  onInput={(e) => {
                    setSsid(e.currentTarget.value);
                    setError(null);
                  }}
                />
              </Field>
            ) : (
              <div class="stack">
                <div class="fields">
                  <Field label="Latitude">
                    <input
                      type="text"
                      inputMode="decimal"
                      placeholder="-33.8688"
                      value={lat}
                      onInput={(e) => {
                        setLat(e.currentTarget.value);
                        setError(null);
                      }}
                    />
                  </Field>
                  <Field label="Longitude">
                    <input
                      type="text"
                      inputMode="decimal"
                      placeholder="151.2093"
                      value={lon}
                      onInput={(e) => {
                        setLon(e.currentTarget.value);
                        setError(null);
                      }}
                    />
                  </Field>
                  <Field label="Radius (meters)">
                    <input
                      type="number"
                      min={25}
                      max={50000}
                      value={radiusM}
                      onInput={(e) => setRadiusM(Number(e.currentTarget.value))}
                    />
                  </Field>
                </div>
                <div class="chips" aria-label="Radius presets">
                  {RADIUS_PRESETS.map((r) => (
                    <button
                      key={r}
                      type="button"
                      class={`button small${radiusM === r ? ' primary' : ''}`}
                      onClick={() => setRadiusM(r)}
                    >
                      {formatRadius(r)}
                    </button>
                  ))}
                </div>
              </div>
            )}
            <div>
              <button type="submit" class="button primary" disabled={busy || offline}>
                {busy ? 'Saving…' : 'Save zone'}
              </button>
            </div>
          </form>
        </section>
      )}

      <Confirm
        open={removing !== null}
        title={removing ? `Remove zone from ${removing.place.name}?` : 'Remove zone?'}
        confirm="Remove zone"
        danger
        busy={busy}
        error={error}
        onConfirm={confirmRemove}
        onClose={() => setRemoving(null)}
      >
        {removing && (
          <>
            <p>{zoneSummary(removing.item.zone)}</p>
            {removing.place.rule_count > 0 ? (
              <p class="muted">
                {removing.place.rule_count} active {removing.place.rule_count === 1 ? 'rule uses' : 'rules use'} this
                place. Removing a zone waits out each active block’s removal delay before loosening it.
              </p>
            ) : (
              <p class="muted">No active rules depend on this place, so it is removed at once.</p>
            )}
          </>
        )}
      </Confirm>
    </div>
  );
}
