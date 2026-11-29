import js from '@eslint/js';
import tseslint from 'typescript-eslint';
import reactHooks from 'eslint-plugin-react-hooks';

/** Attributes whose text the user reads or hears. */
const UI_ATTRIBUTES = new Set(['aria-label', 'placeholder', 'title', 'alt', 'data-tip', 'label']);
/** Words a reader sees. A dictionary key such as plan.empty passed on to t() does not count. */
const hasWords = (text) => /[A-Za-z]{2,}/.test(text) && !/^[a-z]+(\.[A-Za-z0-9]+)+$/.test(text.trim());

/** Is this expression drawn as text: a JSX child or a readable attribute, maybe behind ?: or &&. */
function drawnAsText(node) {
  let p = node.parent;
  while (p && (p.type === 'ConditionalExpression' || p.type === 'LogicalExpression' || p.type === 'TemplateLiteral')) p = p.parent;
  if (!p || p.type !== 'JSXExpressionContainer') return false;
  const host = p.parent;
  return host.type === 'JSXElement' || host.type === 'JSXFragment' || (host.type === 'JSXAttribute' && UI_ATTRIBUTES.has(host.name.name));
}

/** Interface text must come from the dictionary (src/i18n), never be written into a component. */
const noRawText = {
  meta: { type: 'problem', messages: { raw: 'Interface text "{{text}}" is not from the dictionary: add a key to src/i18n/en.ts and use t().' } },
  create(context) {
    const report = (node, text) => context.report({ node, messageId: 'raw', data: { text: text.trim().slice(0, 40) } });
    return {
      JSXText(node) {
        if (hasWords(node.value)) report(node, node.value);
      },
      JSXAttribute(node) {
        const v = node.value;
        if (UI_ATTRIBUTES.has(node.name.name) && v?.type === 'Literal' && typeof v.value === 'string' && hasWords(v.value)) report(node, v.value);
      },
      Literal(node) {
        if (typeof node.value === 'string' && hasWords(node.value) && drawnAsText(node)) report(node, node.value);
      },
      TemplateLiteral(node) {
        const text = node.quasis.map((q) => q.value.cooked).join(' ');
        if (hasWords(text) && drawnAsText(node)) report(node, text);
      },
    };
  },
};

export default tseslint.config(
  { ignores: ['dist'] },
  js.configs.recommended,
  ...tseslint.configs.recommended,
  {
    files: ['src/**/*.{ts,tsx}'],
    plugins: { 'react-hooks': reactHooks },
    rules: { ...reactHooks.configs.recommended.rules },
  },
  {
    files: ['src/**/*.tsx'],
    plugins: { henia: { rules: { 'no-raw-text': noRawText } } },
    rules: { 'henia/no-raw-text': 'error' },
  },
);
