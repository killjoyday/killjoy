import { render } from 'preact';
import { App } from './app';
import { start } from './state/store';
import './styles.css';

const root = document.getElementById('app')!;
if (location.protocol === 'killjoy:') {
  void import('./desktop').then(({ Desktop }) => render(<Desktop />, root));
} else {
  start();
  render(<App />, root);
}
