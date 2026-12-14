import path from "node:path";
import js from "@eslint/js";
import globals from "globals";
import reactHooks from "eslint-plugin-react-hooks";
import tseslint from "typescript-eslint";

function extractFeatureSlice(filePath) {
  const normalized = filePath.split(path.sep).join("/");
  const match = normalized.match(/(?:^|\/)(apps\/[^/]+\/src\/features)\/([^/]+)\//);
  if (!match) return null;
  return { appFeaturesRoot: match[1], sliceName: match[2], fullNormalized: normalized };
}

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
    "no-export-star": {
      meta: {
        type: "problem",
        docs: { description: "Ban wildcard re-exports so package and feature surfaces stay explicit" },
      },
      create(context) {
        return {
          ExportAllDeclaration(node) {
            context.report({
              node,
              message: "Wildcard re-exports (export *) are banned. Use explicit named exports.",
            });
          },
        };
      },
    },
    "no-cross-feature-imports": {
      meta: {
        type: "problem",
        docs: { description: "Ban direct imports between sibling vertical feature slices" },
      },
      create(context) {
        const info = extractFeatureSlice(context.filename);
        if (!info) return {};
        const fileDir = path.dirname(context.filename);
        return {
          ImportDeclaration(node) {
            const spec = node.source.value;
            if (typeof spec !== "string" || !spec.startsWith(".")) return;
            const resolved = path.resolve(fileDir, spec).split(path.sep).join("/");
            const marker = `/${info.appFeaturesRoot}/`;
            const idx = resolved.indexOf(marker);
            if (idx === -1) return;
            const rest = resolved.slice(idx + marker.length);
            const targetSlice = rest.split("/")[0];
            if (targetSlice && targetSlice !== info.sliceName) {
              context.report({
                node: node.source,
                message: `Cross-feature import from "${info.sliceName}" to "${targetSlice}" is banned. Share contracts via @medcontour/protocol or @medcontour/ui and compose in src/app/.`,
              });
            }
          },
        };
      },
    },
  },
};

export default tseslint.config(
  {
    ignores: [
      "**/dist/**",
      "**/node_modules/**",
      "**/wasm-pkg/**",
      "target/**",
      "artifacts/**",
      "crates/**",
      "apps/desktop/**",
      "apps/egui/**",
    ],
  },
  js.configs.recommended,
  ...tseslint.configs.recommended,
  {
    files: ["packages/*/src/**/*.{ts,tsx}", "apps/*/src/**/*.{ts,tsx}"],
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
      "poteto/no-export-star": "error",
      "poteto/no-cross-feature-imports": "error",
      "@typescript-eslint/no-explicit-any": "error",
      "@typescript-eslint/ban-ts-comment": "error",
    },
  },
  {
    files: ["packages/med-protocol/src/**/*.ts"],
    rules: {
      "no-restricted-imports": [
        "error",
        {
          paths: [
            { name: "react", message: "@medcontour/protocol must remain framework-agnostic." },
            { name: "react-dom", message: "@medcontour/protocol must remain framework-agnostic." },
          ],
          patterns: [
            {
              group: ["@tauri-apps/*", "@medcontour/*", "**/wasm-pkg*"],
              message: "@medcontour/protocol is Layer 0 and cannot depend on higher layers.",
            },
          ],
        },
      ],
    },
  },
  {
    files: ["packages/med-vault-client/src/**/*.ts"],
    rules: {
      "no-restricted-imports": [
        "error",
        {
          paths: [
            { name: "react", message: "@medcontour/vault-client must remain React-free." },
            { name: "react-dom", message: "@medcontour/vault-client must remain React-free." },
          ],
          patterns: [
            {
              group: ["@tauri-apps/*", "@medcontour/editor-engine", "@medcontour/ui", "**/wasm-pkg*"],
              message: "@medcontour/vault-client cannot depend on UI or editor engine packages.",
            },
          ],
        },
      ],
    },
  },
  {
    files: ["packages/med-editor-engine/src/**/*.ts"],
    rules: {
      "no-restricted-imports": [
        "error",
        {
          paths: [
            { name: "react", message: "@medcontour/editor-engine must remain React-free." },
            { name: "react-dom", message: "@medcontour/editor-engine must remain React-free." },
          ],
          patterns: [
            {
              group: ["@medcontour/vault-client", "@medcontour/ui"],
              message: "@medcontour/editor-engine cannot depend on vault-client or UI packages.",
            },
          ],
        },
      ],
    },
  },
  {
    files: ["packages/med-ui/src/**/*.{ts,tsx}"],
    rules: {
      "no-restricted-imports": [
        "error",
        {
          paths: [
            {
              name: "react",
              importNames: ["useEffect", "useLayoutEffect"],
              message: "Raw useEffect is banned in @medcontour/ui.",
            },
          ],
          patterns: [
            {
              group: [
                "@tauri-apps/*",
                "@medcontour/editor-engine",
                "@medcontour/vault-client",
                "**/wasm-pkg*",
              ],
              message: "@medcontour/ui cannot depend on runtime transports or vault clients.",
            },
          ],
        },
      ],
      "no-restricted-syntax": [
        "error",
        {
          selector: "CallExpression[callee.name=/^(setTimeout|setInterval)$/]",
          message: "Timers are banned in @medcontour/ui.",
        },
      ],
    },
  },
  {
    files: ["apps/hub/src/**/*.{ts,tsx}"],
    rules: {
      "no-restricted-imports": [
        "error",
        {
          patterns: [
            {
              group: ["@medcontour/editor-engine", "@tauri-apps/*", "**/wasm-pkg*"],
              message: "apps/hub must stay decoupled from WASM, WebGPU, and Tauri editor runtimes.",
            },
          ],
        },
      ],
    },
  },
  {
    files: ["apps/hub/src/features/**/*.{ts,tsx}", "apps/hub/src/app/**/*.{ts,tsx}"],
    rules: {
      "no-restricted-imports": [
        "error",
        {
          paths: [
            {
              name: "react",
              importNames: ["useEffect", "useLayoutEffect"],
              message: "Raw useEffect is banned in product UI. Encapsulate lifecycle plumbing in src/framework/.",
            },
          ],
          patterns: [
            {
              group: ["@medcontour/editor-engine", "@tauri-apps/*", "**/wasm-pkg*"],
              message: "apps/hub must stay decoupled from WASM, WebGPU, and Tauri editor runtimes.",
            },
          ],
        },
      ],
      "no-restricted-syntax": [
        "error",
        {
          selector: "CallExpression[callee.name=/^(setTimeout|setInterval)$/]",
          message: "Timers are banned in product UI. Move lifecycle timers to src/framework/.",
        },
      ],
    },
  },
  {
    files: ["apps/editor/src/features/**/*.{ts,tsx}", "apps/editor/src/app/**/*.{ts,tsx}"],
    rules: {
      "no-restricted-imports": [
        "error",
        {
          paths: [
            {
              name: "react",
              importNames: ["useEffect", "useLayoutEffect"],
              message: "Raw useEffect is banned in product UI. Encapsulate lifecycle plumbing in src/framework/.",
            },
            {
              name: "@medcontour/editor-engine",
              message: "Direct editor-engine imports are banned in UI/app. Go through src/framework/.",
            },
          ],
          patterns: [
            {
              group: ["**/wasm-pkg*", "@tauri-apps/*", "@medcontour/editor-engine/*"],
              message: "Direct WASM/Tauri/engine imports are banned outside packages/med-editor-engine and src/framework/.",
            },
          ],
        },
      ],
      "no-restricted-syntax": [
        "error",
        {
          selector: "CallExpression[callee.name=/^(setTimeout|setInterval)$/]",
          message: "Timers are banned in product UI. Fix synchronization at the root cause or move to src/framework/.",
        },
      ],
    },
  },
  {
    files: ["apps/*/src/framework/**/*.{ts,tsx}"],
    rules: {
      "no-restricted-imports": [
        "error",
        {
          patterns: [
            {
              group: ["../features/*", "../app/*", "**/features/**", "**/app/**"],
              message: "src/framework cannot depend on UI features or app composition.",
            },
          ],
        },
      ],
    },
  }
);
