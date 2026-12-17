import { createSignal, onMount } from "solid-js";
import { FiSun, FiMoon } from "solid-icons/fi";

/** Where the choice is kept. index.html reads it too. */
const STORAGE_KEY = "theme";
/** The canvas of each theme, for the browser's UI. Match index.html. */
const THEME_COLORS = { dark: "#151515", light: "#f7f5f2" };

export function ThemeToggle() {
    const [dark, setDark] = createSignal(true);

    onMount(() => {
        // index.html already applied the class before paint.
        setDark(document.documentElement.classList.contains("dark"));
    });

    const toggle = () => {
        const next = !dark();
        const theme = next ? "dark" : "light";

        setDark(next);
        document.documentElement.classList.toggle("dark", next);
        document
            .querySelector('meta[name="theme-color"]')
            ?.setAttribute("content", THEME_COLORS[theme]);
        try {
            localStorage.setItem(STORAGE_KEY, theme);
        } catch {
            // Site data is blocked, so the choice lasts until the page is left.
        }
    };

    return (
        <button
            onClick={toggle}
            class="p-2 rounded-lg text-ink-dim hover:text-ink hover:bg-surface-2 transition-colors cursor-pointer"
            aria-label={dark() ? "Switch to light theme" : "Switch to dark theme"}
        >
            {dark() ? <FiSun class="w-5 h-5" /> : <FiMoon class="w-5 h-5" />}
        </button>
    );
}
