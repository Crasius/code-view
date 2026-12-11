# Word replacements

Words that blur one meaning, with their replacements. The rules are in `../SKILL.md`; a word not listed here follows them: one meaning, active voice, no filler.

## Verbs

| Do not use | Use |
|---|---|
| utilize, leverage | use |
| perform, execute (an action) | do |
| commence, initiate, kick off, spin up | start |
| terminate, cease | stop, end |
| obtain, acquire | get |
| provide, supply | give |
| assist, facilitate | help |
| attempt | try |
| ensure | make sure |
| determine, ascertain | find, decide |
| investigate, explore | examine, look at |
| address, resolve (a problem) | fix |
| surface, expose (information) | show, report |
| impact (verb) | change, affect |
| deprecate, sunset | remove |
| enable, disable (a setting) | turn on, turn off |

## Fillers to delete

| Do not use | Use |
|---|---|
| simply, just, basically, actually | delete the word |
| robust, seamless, powerful, elegant | delete the word |
| comprehensive, holistic | complete, all |
| properly, correctly | delete it, or name the criterion |
| various, several | the number, or the list |
| etc., and so on | the remaining items |
| significant, substantial | the number |

## Phrases

| Do not use | Use |
|---|---|
| in order to | to |
| prior to | before |
| subsequent to | after |
| due to the fact that | because |
| in the event that | if |
| at this point in time | now |
| going forward | from now |
| a number of | some, or the exact number |
| it is recommended that you, you should | the outcome, stated as a fact |
| there is a need to | must |
| functionality | function, feature |

## Rewrites

Code comment, before:

```
// This is basically a workaround for the fact that the storage client may
// occasionally fail to return the file, so we retry here to ensure robustness.
```

After:

```
// The storage client returns no file during a failover. Three retries cover the window.
```

Commit subject, before: `Various improvements and fixes to the import flow, including some refactoring`

After: `Move the import retry limit into the job settings`

Acceptance line, before: `The system should be able to properly handle the case where a user attempts to publish a release that has no files.`

After: `If a release has no file, the publish button is off and the page shows the reason.`
