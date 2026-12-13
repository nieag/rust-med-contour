import js from "@eslint/js";
import globals from "globals";
import reactHooks from "eslint-plugin-react-hooks";
import tseslint from "typescript-eslint";

const potetoPlugin = {
  rules: {
    "no-comments": {
      meta: {
        type: "problem",
        docs: { description: "Ban comments so code stays self-documenting without stale prose" },
      },
      create(context) {
        return {
          Program() {
            for (const comment of context.sourceCode.getAllComments()) {
              context.report({
                loc: comment.loc,
                message:
                  "Comments are banned (Code is Memory). Refactor into a self-documenting identifier/helper or fix the root cause instead of annotating workarounds.",
              });
            }
          },
        };
      },
    },
    "no-disable-directives": {
      meta: {
        type: "problem",
        docs: { description: "Ban lint/type suppression escape hatches" },
      },
      create(context) {
        return {
          Program(node) {
            const text = context.sourceCode.text;
            for (const token of ["eslint-disable", "@ts-ignore", "@ts-expect-error", "@ts-nocheck"]) {
              if (text.includes(token)) {
                context.report({
                  node,
                  message: `Suppression directive "${token}" is banned. Fix the root cause or upgrade the guardrail.`,
                });
              }
            }
          },
        };
      },
    },
  },
};

export default tseslint.config(
  { ignores: ["dist", "src/wasm-pkg"] },
  js.configs.recommended,
  ...tseslint.configs.recommended,
  {
    files: ["src/**/*.{ts,tsx}"],
    languageOptions: {
      ecmaVersion: 2022,
      globals: globals.browser,
    },
    plugins: {
      "react-hooks": reactHooks,
      poteto: potetoPlugin,
    },
    rules: {
      ...reactHooks.configs.recommended.rules,
      "poteto/no-comments": "error",
      "poteto/no-disable-directives": "error",
      "@typescript-eslint/no-explicit-any": "error",
      "@typescript-eslint/ban-ts-comment": "error",
    },
  },
  {
    files: ["src/features/**/*.{ts,tsx}", "src/App.tsx"],
    rules: {
      "no-restricted-imports": [
        "error",
        {
          paths: [
            {
              name: "react",
              importNames: ["useEffect", "useLayoutEffect"],
              message:
                "Raw useEffect is banned in product UI. Encapsulate lifecycle plumbing in src/framework/.",
            },
            {
              name: "../engine/wasmTransport",
              message: "Direct runtime transport imports are banned outside src/engine/.",
            },
            {
              name: "../engine/tauriTransport",
              message: "Direct runtime transport imports are banned outside src/engine/.",
            },
          ],
          patterns: [
            {
              group: ["**/wasm-pkg*", "@tauri-apps/*"],
              message: "Direct WASM/Tauri imports are banned outside src/engine/.",
            },
          ],
        },
      ],
      "no-restricted-syntax": [
        "error",
        {
          selector: "CallExpression[callee.name=/^(setTimeout|setInterval)$/]",
          message:
            "Timers are banned in product UI. Fix synchronization at the root cause or move to src/framework/.",
        },
      ],
    },
  },
  {
    files: ["src/shared/**/*.ts"],
    rules: {
      "no-restricted-imports": [
        "error",
        {
          paths: [
            { name: "react", message: "src/shared must remain framework-agnostic." },
            { name: "react-dom", message: "src/shared must remain framework-agnostic." },
          ],
          patterns: [
            {
              group: ["@tauri-apps/*", "../engine*", "../framework*", "../features*", "**/wasm-pkg*"],
              message: "src/shared cannot depend on runtime or UI layers.",
            },
          ],
        },
      ],
    },
  }
);
