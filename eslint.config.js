import js from "@eslint/js";
import globals from "globals";
import reactHooks from "eslint-plugin-react-hooks";
import tseslint from "typescript-eslint";

export default tseslint.config(
  // Local tool folders hold other checkouts (.claude/worktrees); ESLint does not read .gitignore.
  // makepkg leaves a Cargo target and the staged package under packaging/arch.
  {
    ignores: [
      "dist",
      "src-tauri",
      "core",
      "target",
      "v1",
      ".claude",
      ".ignored",
      ".superpowers",
      "packaging/arch/src",
      "packaging/arch/pkg",
    ],
  },
  {
    extends: [
      js.configs.recommended,
      ...tseslint.configs.recommendedTypeChecked,
      reactHooks.configs.flat.recommended,
    ],
    files: ["**/*.{ts,tsx}"],
    languageOptions: {
      ecmaVersion: 2020,
      globals: globals.browser,
      parserOptions: {
        projectService: true,
        tsconfigRootDir: import.meta.dirname,
      },
    },
  },
  {
    // act(async () => ...) is how tests flush pending updates.
    files: ["**/*.test.{ts,tsx}"],
    rules: { "@typescript-eslint/require-await": "off" },
  },
  {
    files: ["scripts/**/*.ts"],
    languageOptions: { globals: globals.node },
  },
  {
    files: ["*.config.{js,ts}"],
    extends: [tseslint.configs.disableTypeChecked],
    languageOptions: { globals: globals.node },
  },
);
