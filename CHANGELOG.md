# Changelog

This file lists what changed in Code View for the people who use it. Each release on [GitHub Releases](https://github.com/Crasius/code-view/releases) and [Creative Downloads](https://creative-downloads.com/s/SSknYmWQ) carries its section as release notes.

## 0.1.22 (2026-12-18)

### New

- **Bitbucket Cloud.** Connect a bitbucket.org account with an Atlassian API token and choose its workspaces. Your Bitbucket pull requests show in the lists beside the other platforms, with their pipelines and changed lines. On a pull request you can comment on changed lines, reply, edit, delete and resolve comments, approve or request changes, add reviewers, switch between draft and ready, merge with the strategies the target branch allows, and decline. The Pipelines tab shows Bitbucket Pipelines with their steps and logs, and "Run again" starts a pipeline anew. Bitbucket has no labels, cannot reopen a declined pull request and offers no auto-merge to apps, so Code View shows none of these for it.

## 0.1.21 (2026-12-17)

### Improved

- **Line counts in every pull request list.** The size column now counts the changed lines of every pull request on screen by itself, whatever its size: also in a GitHub repository's list, for Azure DevOps pull requests with more than 20 changed files and for GitBucket pull requests whose commits were not fetched yet. "Count lines" remains for GitHub and GitLab connections without a token, whose hosts allow only a few requests an hour, and to retry a count that failed.

## 0.1.20 (2026-12-17)

### Changed

- **Tokens and passwords travel over https only.** Code View no longer sends a token, password or sign-in cookie to a server over plain `http://` on another machine, for every platform. A server on your own computer (`localhost`, `127.0.0.1`, `::1`) still works over `http://`.
- **`http://` addresses become `https://`.** When you add a connection, an `http://` address is corrected to `https://`, keeping host, port and path. Saved connections with an `http://` address switch to `https://` when Code View starts; their token stays where it is. A server that answers only plain `http://` can no longer be connected.
- Code View no longer follows a redirect from a server to plain `http://` on another machine, and fetches git repositories over `https://` when the server names an `http://` clone address.

### New

- **GitBucket version warning.** When you connect a GitBucket server older than 4.48.0, the oldest version Code View supports, the access step says so, notes that some features may not work and links to GitBucket's releases. You can still save the connection.

## 0.1.19 (2026-12-16)

GitBucket support is still experimental.

### New

- **Comments on changed lines on GitBucket.** Read, write, reply to, edit and delete comments on diff lines, as in GitBucket's own pull request page. GitBucket's API has no line comments, so Code View uses GitBucket's web pages for them, signed in with the password you keep with the connection. Line comments of public repositories show without it.
- **Draft to ready on GitBucket.** Mark a draft pull request ready for review. GitBucket cannot turn a pull request back into a draft.
- **Merge state on GitBucket.** The Overview shows whether a pull request merges cleanly, has conflicts or is blocked by required statuses, read from GitBucket's merge page with your password.
- **Assignees on GitBucket.** GitBucket has assignees instead of reviewers. Code View shows them in the pull request list and on the pull request page, and adds or removes them there with your password. The "Reviewed by" filter finds a person's assigned pull requests.

### Improved

- On GitBucket the pipelines tab is called "Checks" and shows the commit statuses your CI reports, since GitBucket has no pipelines of its own. Texts that spoke of pipelines, reviewers or votes now name what GitBucket has.
- Where something on GitBucket needs your password, Code View says so in place and offers "Add password".

## 0.1.18 (2026-12-16)

### New

- **GitBucket support (experimental).** Code View now connects to your own GitBucket server, version 4.48.0 or later. GitBucket is new in Code View and marked experimental, so reports from your server are welcome.
- **Connecting.** Add your server with its address; a server under a path such as `https://git.example.com/gitbucket` works too. Then sign in with your GitBucket username and password: Code View signs in on GitBucket's own sign-in page, creates a personal access token named "Code View" there, signs out and checks the token. You can also create a token yourself; once you typed your username, the link leads straight to your account's Applications page. Accounts that sign in through single sign-on create their token that way, since such accounts usually have no GitBucket password.
- **What works on GitBucket:**
  - Lists of your pull requests, those assigned to you and those of each repository, including repositories where you are a collaborator, with line counts and checks.
  - Pull requests with their diff, files, commits, description and labels.
  - General comments: write, edit and delete your own.
  - Opening pull requests, also as a draft, and editing their title, description and target branch.
  - Closing, reopening and merging as a merge commit, squash or rebase, optionally deleting the source branch.
  - Commit statuses that your CI posts, shown as checks with their links.
  - Links to GitBucket pull requests, issues and comments, and `#12` references in texts.
  - Images from the repository, and images attached to comments (see below).
- **Not yet in Code View:** comments on changed lines, switching an open pull request between draft and ready, and the merge conflict state before merging. GitBucket offers these only in its web interface, not in its API; write line comments in GitBucket in the browser for now. Until then the Overview says "Checked when merging" instead of a conflict state.
- **What GitBucket does not offer, so Code View does not show it:** resolving conversations, approvals and votes, reviewers (the "Reviewed by" filter finds no GitBucket pull requests), auto-merge, and pipeline jobs, logs and reruns.
- **Images in private repositories.** GitBucket shows images uploaded to a pull request's description or comments in private repositories only to signed-in browsers; images from the repository itself load with the token. Keep your GitBucket password with the connection and Code View signs in for them; the password rests in your system's credential store like the token. Without it, or for accounts that sign in through single sign-on, the image offers "Open in browser" and "Add password". On a server reached over plain `http://`, such images open in the browser only.
- **Good to know.** Each sign-in with username and password creates a new "Code View" token on your account; you can remove old ones on GitBucket's Applications page. Without groups picked for the connection, Code View looks through up to 100 users and groups of the server to find your repositories.

### Improved

- A card for an image that cannot load uses the full width and shows its whole reason instead of cutting it off.
- The merge status line on a pull request's Overview keeps its headline whole in the smallest window and moves its detail to a line of its own.

## 0.1.17 (2026-12-16)

### New

- You can filter the pull request lists by label: click a label on a row and the list shows only pull requests with that label. Click more labels to narrow further, since a pull request must carry all of them. The bar under the header shows the labels in use, with an x on each and "Clear label filter". The filter holds on the overview, the Favorites lane and every repository's list, also after a restart.
- A label in the Labels card of a pull request's Overview opens its repository's list filtered by that label.

### Improved

- Button labels sit level with their icons; before, the words sat about a point lower.

## 0.1.16 (2026-12-14)

### New

- You can open pull requests from the app on GitHub, GitLab and Azure DevOps. Ctrl+N, or the plus in a repository's list header, opens a form that is already filled in: the repository you are looking at, the most recently updated branch as source, the default branch as target and a title made from the branch name. You can search both branches, write the description in the Markdown editor, create the pull request as a draft, and Ctrl+Enter opens it and shows it.
- You can edit a pull request's title, target branch and description where they show. Double-click the title or press E to edit it in place, use the pencil after the target branch to pick another one, and the pencil on the description card to edit the description. Each save sends only the part you changed.

### Improved

- The overview's header bar looks like a repository's: Active, Merged and Abandoned are tabs, and the role and the repository are pickers beside them.
- The overview, the Repositories page and a repository's list no longer repeat their name as a large heading below the breadcrumb, so the list starts higher.

## 0.1.15 (2026-12-10)

### Fixed

- On GitHub, the comment button and a selection of lines offer a comment only where GitHub takes one: on changed lines and the three lines around them, whatever context the diff shows. Before, with more context, a comment on lines farther away failed with "Validation Failed".
- When GitHub refuses a comment on a line, the message says GitHub's reason instead of only "Validation Failed".

## 0.1.14 (2026-12-09)

### Improved

- The pull request header lines up its text, branch chips, icons and avatar on one line, so the words no longer sit a little lower than the chips beside them.
- In the rendered Markdown diff, marked code and marked prose in the same line fill the same band, so a marked code span no longer hangs below the words beside it.

### Fixed

- On GitHub, a repository's list filtered to "Reviewed by" someone, or to "Reviewed by Me", now shows the pull requests they already reviewed, not only those still waiting for their review.

## 0.1.13 (2026-12-05)

### Improved

- The Repositories page remembers the connection you picked. After a restart it opens on that connection again instead of the first one.
- Search fields show their magnifier as an icon beside the hint, and the hint text sits centered in the field.

## 0.1.12 (2026-12-05)

Most of this release is about the pull request lists. The first start after the update does not show the pull request lists, pull requests and comments that the previous version saved. Each loads from its host once, and later starts show the saved rows again.

### New

- Every pull request list says how current it is. The page header and each card show when the list was last checked, for example "Checked 2 min ago", and a click checks again. They say "Saved" with an age when the rows are a copy from an earlier run. While the host makes the app wait, they count down to the next try, and a click tries at once.
- When a list fails to load, it offers the fix for what went wrong: "Fix" for a refused sign-in, "Authorize" for single sign-on, "Remove star" for a starred repository that is gone, and "Retry" for the rest. When parts of a list fail in different ways, it says how many, for example "2 of 3 not updated". "Show" then lists each failed part with its own button, and "Retry all" retries the ones that can be tried again.
- The repository filter of the overview shows a repository's own pull requests, also when none of the loaded rows names it. The repository picker also lists the repositories the Repositories page knows and ends with "Browse repositories".

### Improved

- The pull request lists stay current by themselves. They refresh in the background while the window is visible, whether it has the focus or not, and at a slower pace while it is minimized. Before, they waited until you came back to the window. A refresh that runs on its own no longer shows on the list, and the rows update when its answer arrives.
- The lists you use stay current while another page is open: the overview while you read a pull request, Favorites, the lists of the last three repositories you opened, and the state filter you switched away from. Going back shows current rows without a reload.
- Lists show their first rows sooner on accounts with many organizations, groups or repositories. Rows appear as each of them answers, and the list's status counts along, for example "Loading 2 of 3". Before, a list showed its rows once all of it had loaded. On GitHub your own pull requests and review requests no longer wait until your organizations have been looked up. On GitLab, groups and projects load several at a time.
- One repository, group or organization that fails no longer fails the whole list. It keeps its rows and its age. After a network or server error the app tries it again by itself, first after a few seconds and then less often.
- The lists slow down when you are away. Normally they refresh about every 2 minutes. After 30 minutes without mouse or keyboard input they refresh every 5 minutes, and after 2 hours every 15 minutes. The next click or key brings back the normal pace. When a host's request quota runs low, the lists you are not looking at wait for its reset, and such a list says "slowed" in its status. On a connection with dozens of starred repositories or organizations, their lists refresh less often, and your own pull requests keep the normal pace longest.
- In the overview, active lists reach past the first 100 pull requests of a connection. "Created by me" and "Assigned to me" read up to 1,000 active pull requests. On Azure DevOps, "All" shows the 100 newest active pull requests at once and then loads the older ones, up to 1,000 per organization.
- Where a list holds more pull requests than it shows, GitHub and GitLab lists now pick the most recently updated ones, so an older pull request with new activity is listed. A list cut at its limit says how many pull requests it shows. On an overview card the note offers "Choose repository", and a repository's or project's own list adds the host's total where the host gives one.
- On GitHub, a few lists are shorter than before. In Favorites, "Created by me" and "Assigned to me" load ten starred repositories with one search that lists up to 300 active pull requests, or up to 100 under "Merged" or "Abandoned". A repository's "Merged" or "Abandoned" list looks through fewer closed pull requests than before and can end before it reaches 100.
- On GitLab, the lists of your own merge requests leave out merge requests of archived projects.
- A repository's list opens with the pull requests other lists already loaded while its own list loads. A pull request shows the same reviewers, approvals, checks and line counts in every list, and checks and approvals follow every refresh.
- When the app reads a pull request, the lists show what it found right away. A pull request that was merged, closed, retitled or pushed on the host updates or leaves its row as soon as you open it or a link to it, without waiting for the list's next refresh. The same goes for the pull requests the app reads ahead when you rest the pointer on a row.
- The lists keep what you are reading in place when a background refresh adds or removes pull requests above it, or an account's card above finishes loading. At the top of a list new pull requests still appear at the top.
- A repository's section header says "Last activity" with the time of the newest change among its pull requests, or "Newest created" on Azure DevOps. It said "Updated" before, which read like the time the list was refreshed.
- On GitHub, a token that cannot list your organizations no longer quietly limits the overview to your own account. The overview shows a warning that leads to the fix, and the organizations found before stay listed. The overview also covers every organization you belong to, past the first 100.
- When GitHub's GraphQL limit runs out, the lists and pull request details that load through it no longer fail. They wait until the reset time GitHub names, and the rest of the app keeps loading. "Retry now" no longer sends every waiting request at once. It lets one request through as a test, and the wait ends only when the host accepts it.
- While the Azure CLI renews the sign-in of an Azure DevOps connection, only that connection's refreshes wait. Your other connections keep refreshing.
- After you save a connection with a new token, its lists reload right away, without waiting for their next refresh. Lists that were refused a sign-in also load again as soon as the sign-in is renewed. With a token of another account, "Created by me" shows that account's pull requests at once, and the "Me" filter follows the new account without a restart.
- When several lists hold the same pull request, the search in the title bar shows its current title. Before, it could show an older copy from one of the lists. The search lists up to 200 matches.
- Clicking "Pull requests" in the navigation while the overview is open refreshes it, like F5.
- A checkout that cannot follow a new commit because git failed tries again by itself several times. When the app cannot tell how far behind the checkout is, its chip says "Checked out · Not updated" with the reason on hover, and the menu offers "Update checkout" in that case too.

### Fixed

- A refresh you ask for while the list is loading is no longer lost. It runs as soon as that load is done.
- A pull request you merged, your vote, or adding yourself as a reviewer no longer flips back in the lists when the host takes more than two minutes to show the change. The lists keep your change for several more minutes while the host catches up.
- A pull request that changed on the host is marked as changed in the list once, even when several lists report the change one after the other. A pull request you just read on its page is no longer marked as changed at the next refresh.
- A GitHub pull request that appears both in your own lists and in its repository's list no longer switches its author between the profile name and the login.
- A GitHub pull request that is updated while a long list loads no longer goes missing from that list until the next refresh.
- A wrong clock on this computer no longer shortens or stretches a rate-limit pause.
- An Azure DevOps permission error that arrives while Azure DevOps is slowing down your requests is no longer taken for a rate limit. It shows as a permission problem.
- When the app cannot reach a host to learn who you are, it tries again after a minute. Before, the "Me" filter stayed empty until the next start.

## 0.1.11 (2026-12-01)

### Improved

- In a GitHub repository, "Reviewed by" also finds the people who have already submitted their review. The reviewers of a GitHub pull request in the list show whether they approved or asked for changes.

## 0.1.10 (2026-12-01)

### New

- You can filter the pull requests of a repository by author or by reviewer. The person picker offers "Anyone", "Me" and the people the list shows, and you can type a name to search it.

### Improved

- Each account card shows a progress bar while its list refreshes.

## 0.1.9 (2026-11-30)

This release has no changes in the app.

## 0.1.8 (2026-11-30)

### Improved

- Every download comes with a build provenance attestation from GitHub, which records the commit the file was built from.

## 0.1.7 (2026-11-30)

### Improved

- Inline code in rendered Markdown sits on the same baseline as the text around it, and every line of rendered text has the same height. The rich text editor for comments shows inline code the same way.
- A code block inside a list or a quote keeps one font.

### Fixed

- The buttons of the Reviewers card move below each other when the card is too narrow for both.
- A button in an empty list stays centred when its text has to be shortened.

## 0.1.6 (2026-11-29)

### New

- You choose what the assistant may do. In Read only, the agent reads the pull request's checkout and runs only commands that change nothing. In Auto, it runs in its CLI's own auto mode with your settings and can edit files and run commands. You set the mode in Settings and can switch it in every conversation.
- Settings has a field "Instructions for the agent" where you edit the instructions a new conversation starts with. A conversation's menu shows the prompt it started with.
- When Claude Code or Codex asks you something in Auto, the question shows as a card in the conversation and you answer it there.
- The conversation shows every call the agent makes, with its input, its output, the steps of its sub-agents and the calls it was refused.
- The composer has review presets for common questions, keeps a follow-up you type while an answer runs, and lets you choose the model's effort.
- When the agent changed files in its checkout, you can view the changes, copy them as a patch, discard them or remove the checkout. Code View asks before it moves a checkout with changes.
- Settings shows whether Claude Code and Codex are ready to use and how to fix them when they are not.

### Improved

- When an answer stalls or fails, the conversation says so and offers the next step, for example a retry. Stop ends an answer that hangs.
- Conversations stay readable after an update, and old conversations are removed after a while.

### Fixed

- Long pull request labels and a long button in an empty list stay inside their column.

## 0.1.5 (2026-11-28)

### Improved

- A drop-down list is as wide as its longest choice.
- A row of the connection picker is highlighted across the full width of the list when you hover it.

## 0.1.4 (2026-11-28)

This release has no changes in the app.

## 0.1.3 (2026-11-27)

This is the first public release of Code View. The [README](https://github.com/Crasius/code-view#features) lists what it can do.
