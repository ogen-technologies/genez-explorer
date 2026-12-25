import { ready } from './module.js';
const counter = document.querySelector('#counter');
counter.addEventListener('click', () => counter.textContent = String(Number(counter.textContent) + 1));
document.querySelector('#result').textContent = ready;
document.documentElement.dataset.module = ready;
