# Security Policy

## Supported versions

| Version | Supported |
| --- | --- |
| 0.1.x | Yes |

Armillary is pre 1.0. Security fixes land on `main` and are released in the next patch or minor release. There are no long lived release branches.

## Reporting a vulnerability

Report suspected vulnerabilities privately through [GitHub private vulnerability reporting](https://github.com/draarivpatel-ui/armillary/security/advisories/new). Do not open a public issue, public pull request or discussion with exploit details.

Include:

- the version or commit tested
- the smallest reproduction steps or synthetic input that demonstrates the problem
- the boundary you expected Armillary to enforce
- the observed effect, especially any credential exposure, unintended file read or archive integrity failure

Use synthetic fixtures only. Do not include live credentials, real session transcripts, private repository contents or personal data in a report. Rotate any credential used in a proof of concept before sending it.

## Response and coordinated disclosure

- Reports are acknowledged within 48 hours.
- An initial assessment, including whether the report is in scope, is sent within 7 calendar days.
- Confirmed issues are fixed or mitigated as soon as practical.
- Public disclosure is coordinated with the reporter. The default disclosure window is up to 90 days from acknowledgment, with earlier disclosure when a fix is available or a jointly agreed extension when more work is required.

Credit is offered in the advisory unless you ask to stay anonymous. This project does not operate a paid bounty.

## Scope

In scope:

- access to a credential file, secret store or real user data outside the documented import boundary
- failure of redaction or masking that exposes credentials in the interface, archive, search index, screenshots or exported artifacts
- path escape, symlink traversal or archive corruption affecting files outside the intended Armillary data location
- script injection, HTML injection or remote content execution through imported transcripts, Markdown, tool output or search snippets
- privilege or permission misuse in the Tauri boundary
- network access in application code, because the application is documented as local first

Out of scope:

- vulnerabilities in a third party agent that created the imported data
- synthetic decoy credential fixtures that tests intentionally place in the repository
- data a user deliberately imports or displays in their own local copy
- the unsigned build warning documented in the README, unless a report shows a new integrity failure beyond that known limitation
- findings in a repository or service you do not own, unless they demonstrate a defect in Armillary itself

## Safe harbor

Good faith research on your own copy of the project is welcome. We will not pursue legal action for research that follows this policy, avoids privacy violations and does not degrade service for other users.
