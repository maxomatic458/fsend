const SOURCES = { brand: "/brand/logo.svg", flame: "/brand/logo-flame.svg" };

/** Decorative, and not draggable so it is never dropped as a file. */
export function Logo(props: { class?: string; tint?: keyof typeof SOURCES }) {
    return (
        <img src={SOURCES[props.tint ?? "brand"]} alt="" draggable={false} class={props.class} />
    );
}
