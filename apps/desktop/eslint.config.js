import tsParser from "@typescript-eslint/parser";
import reactHooks from "eslint-plugin-react-hooks";

// TypeScript already covers types and unused code. This config exists for the
// mistakes it cannot see: hooks called conditionally and stale dependencies.
export default [
  { ignores: ["dist/**", "src-tauri/**", "vendor/**", "tester-artifacts/**"] },
  {
    files: ["src/**/*.{ts,tsx}"],
    languageOptions: {
      parser: tsParser,
      parserOptions: { ecmaFeatures: { jsx: true } },
    },
    plugins: { "react-hooks": reactHooks },
    rules: {
      "react-hooks/rules-of-hooks": "error",
      "react-hooks/exhaustive-deps": "warn",
    },
  },
];
