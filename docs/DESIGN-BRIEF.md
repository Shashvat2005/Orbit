# Orbit design brief

During Phase 0 and Phase 1, do not implement the production frontend or spend substantial model usage on visual exploration.

## Design authority

Impeccable is the designated skill for all future user-facing design and frontend development. Verify that it is available before design work, and follow its installed instructions, context initialization and relevant workflows. Use it for exploration, interface architecture, implementation, critique, accessibility, responsiveness, motion and polish. Backend-only work does not require Impeccable.

Astra Extra High owns creative direction, design system architecture, UX decisions, interaction patterns, visual critique and final design approval. Luna High implements Flutter components, responsive layouts, animations, interactions and established tokens. Terra Medium handles routine component variants, widget tests, accessibility checks and repetitive theme integration. All UI implementers follow the established Impeccable-generated system. Individual agents must not invent independent visual styles, colors, typography or interaction patterns.

## Vision and direction

Orbit should feel like a professionally designed native product worth paying for. It should communicate precision, reliability, simplicity, connectivity, ownership, privacy, technical sophistication and effortless file management. Establish a recognizable identity while keeping file management fast, predictable, intuitive and information-dense.

Study Finder for filesystem familiarity, Apple Files for mobile navigation, Apple Photos for media browsing, Linear for typography and interaction precision, Raycast for responsiveness and keyboard workflows, Arc for identity, Things 3 for restraint and detail, and macOS System Settings for native conventions. Use references selectively without reproducing interfaces or creating a generic imitation.

Explore controlled translucency, subtle depth and material hierarchy, exceptional typography, precise spacing, purposeful accents, elegant storage visualization, consistent icons, fluid microinteractions, subtle connectivity indicators and context-aware controls. Design both appearances carefully. Use references to orbital movement, connected devices and spatial relationships when useful, without making the whole app space-themed.

Avoid generic AI dashboards, excessive glassmorphism or gradients, unnecessary glow, obstructive decorative animation, excessive rounded containers, cards around every element, oversized productivity headings, whitespace that reduces file visibility, generic purple and blue SaaS aesthetics, arbitrary floating navigation, unnecessary analytics, repetitive hierarchy and a default Material appearance throughout.

## Exploration and system

Before production frontend implementation, initialize Impeccable's project context and establish Orbit's product and design context. Develop three genuinely distinct directions using representative desktop and mobile screens, rendered mockups or functional prototypes. Critique each with Impeccable and evaluate usability, differentiation, accessibility, performance and implementation complexity. Present alternatives for the user's selection, establish the selected identity and document the system before scaling implementation. Do not commit to an aesthetic prematurely.

Maintain a project-level `DESIGN.md` and reusable Flutter tokens and components. Define brand identity, color and semantic colors, typography, spacing, radii, elevation, materials, iconography, component anatomy, states, navigation, motion and durations, responsive behavior, light and dark modes, accessibility and platform adaptations. Avoid scattered arbitrary visual constants.

## Experiences and coverage

Desktop workflows need keyboard-first operation, mouse and trackpad support, drag and drop, context menus, multi-selection, shortcuts, resizable layouts, multiple window sizes, dense listings, breadcrumbs, grid and list views, optional dual-pane exploration, persistent transfer monitoring and native conventions.

Design mobile independently for one-handed use, touch controls, native navigation, gestures, photo and destination selection, upload management, media previews, storage management, clear permission requests and appropriate bottom sheets.

Cover onboarding, pairing, home, file explorer, connected devices, storage volumes, photos, transfer center, favorites, offline files, search, settings, file details, permissions and security. Explicitly design empty storage, absent or offline devices, disconnected drives, slow connections, interrupted transfers, insufficient storage, permission failures, conflicts, loading, verification progress, failed operations, partial success, recovery, destructive confirmations and stale cached information.

## Visual quality assurance

Use Impeccable for critique and refinement. Inspect rendered screenshots across representative desktop and mobile dimensions, compact and expanded windows, and both appearances. Check keyboard navigation, contrast, readability, accessibility semantics, reduced motion, long filenames, unusual content and animation performance on target hardware. Correct visual inconsistencies before completion. Use Flutter-native tests and screenshot tools where browser-oriented Impeccable tools do not apply. Source inspection alone is not visual verification.
