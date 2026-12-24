# ADR-004 · The Threads column is a web view

#decisions

**Status**: Accepted
**Date**: 2026-12-24

---

## Context

We want Threads beside Bluesky, above all its For You feed. Meta's Threads API can look up a public profile's posts, search by keyword and publish, but its docs show no endpoint for the For You feed, the Following feed or the list of people you follow. The lookups that do exist need Meta's App Review before they return other people's posts.

Instagram's private API has the feeds. Using it breaks Meta's terms and risks the user's account.

## Decision

The Threads column loads the real threads.com in a second native web view placed over the column body (`components/threads_web.rs`). threads.com refuses to load in an `<iframe>`.

- A native view always paints above the page, so a script reports the column's position and whether a sheet covers it. Rust moves or hides the view to match.
- The view has no bridge to Smooblue and cannot reach the Bluesky session.
- Threads, Instagram and Facebook pages stay in the column, because sign-in uses them. Every other link goes through `safe_open` ([[ADR-002-Safe-Open-Allowlist]]).

## Consequences

- For You, Following, liking, replying and posting work without an app review.
- Posts cannot be mixed into a Bluesky column, filtered or reached with `j`/`k`. That needs the official API and is a separate piece of work.
- The page used about 300 MB in its own process when measured. Closing the column frees it.
- macOS only. On Linux the column offers to open Threads in the browser.
