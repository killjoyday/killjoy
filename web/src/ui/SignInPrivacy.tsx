export function SignInPrivacy({ detailsOnly = false }: { detailsOnly?: boolean }) {
  return (
    <div class="small muted measure" style={{ marginTop: '12px' }}>
      {!detailsOnly && <p>By default, Killjoy stores a copy of your keys to connect new devices and can read your synced data.</p>}
      <details style={{ marginTop: '6px' }}>
        <summary>Privacy options</summary>
        <p style={{ marginTop: '6px' }}>
          Signing in with a passkey doesn’t lock your data. You can turn on Passkey lock in Account so Killjoy
          can’t read it, or pair devices directly without signing in.{' '}
          <a href="https://killjoy.day/privacy" target="_blank" rel="noopener noreferrer">Privacy policy</a>
        </p>
      </details>
    </div>
  );
}
