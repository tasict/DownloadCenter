# Tests

The unit tests are beside the code (`dcd/crates/*`, `sh tools/build-dcd.sh
test`). What is here tests a whole Download Center from outside. Every script
needs Docker and says at its top how it is used; a `<bundle>` is a folder with
`bin/` and `shared/`, and `BEFORE` names one of 1.5.1.

| Path | Question |
|---|---|
| `contract/` | Does it behave like 1.5.1 towards everything outside it? The answers of 1.5.1 are recorded there; see its `README.md` |
| `interruptions/` | Is every file whole, delivered once and nothing left behind when the daemon and its engines are killed at any moment? |
| `browser/` | Does every page and every button of the web interface work in Chromium, Firefox and WebKit, within the page's own security policy? |
| `endurance/` | Does it hold out for days without growing? |
| `fixtures/data/` | Does it go on with the data folders of older versions? |
| `fixtures/service/` | Does the service script start, stop and watch it as it should? |
| `fixtures/package/` | Which files are in a package, and with which rights? |
| `vectors/` | Inputs and answers of single functions, recorded from the version before 2.0; the unit tests read them |

Before a release: `contract` with `BEFORE`, `interruptions` with and without
`ACL=1` and `ACL=2`, both parts of `fixtures`, `browser`, and `endurance` with the programs
that are to be shipped.
