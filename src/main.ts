import 'pretendard/dist/web/variable/pretendardvariable.css';
import './app.css';
import { mount } from 'svelte';
import App from './App.svelte';
import StudiumMini from './lib/StudiumMini.svelte';
import { isAndroid } from './lib/platform';

// The phone shell (PHASE6-PLAN §2.1, DECISIONS D57) follows the platform, not the width: its CSS sits
// under :root[data-form=phone], set before the first paint, so a desktop window never meets it.
if (isAndroid) document.documentElement.dataset.form = 'phone';
const view = new URLSearchParams(window.location.search).get('studium-mini') === '1' ? StudiumMini : App;
mount(view, { target: document.getElementById('app')! });
