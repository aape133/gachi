// What `npm run lint` holds the hand-written JavaScript to: the app's screen (ui/), the
// site's script, and the Node scripts. The recommended rules (mistakes, not
// style), with what each place may take for granted.
import js from '@eslint/js';
import globals from 'globals';

export default [
  { ignores: ['**/node_modules/**', 'target/**', 'app/gen/**', 'worker/.wrangler/**', 'worker/worker-configuration.d.ts'] },
  js.configs.recommended,
  {
    rules: {
      // (taking a key out by naming it beside `...rest`, an argument a stand-in ignores, a
      // catch that has nothing to do: meant, where they stand)
      'no-unused-vars': ['error', { ignoreRestSiblings: true, argsIgnorePattern: '^_' }],
      'no-empty': ['error', { allowEmptyCatch: true }],
    },
  },
  {
    files: ['ui/**/*.js', 'worker/public/**/*.js'],
    languageOptions: { ecmaVersion: 2024, sourceType: 'script', globals: { ...globals.browser } },
  },
  {
    files: ['worker/scripts/**', 'worker/site/**', 'worker/test/**', 'scripts/**/*.mjs', 'eslint.config.js'],
    languageOptions: { ecmaVersion: 2024, sourceType: 'module', globals: { ...globals.node } },
  },
];
