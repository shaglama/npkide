# Unreleased

- **Trace refuses a program argument that contains a line break or any other control character.** 0.1.0 refused only a backtick. A line break got through, and LLDB ran what followed it as a debugger command, `platform shell` included, so such an argument could run any shell command. The workbench's own argument box cannot send one; `npkdb --trap` and the workbench's HTTP route could.
- **npkfmt keeps a private file's text private while it rewrites it.** The temporary file it fills is now readable only by you until it takes the file's own mode; in 0.1.0 it had the mode any new file gets.
- **npkfmt refuses a read-only file again.** 0.1.0 replaced it and reported success.
- **Formatting a range never deletes or repeats a comment.** Two alike comments could be paired wrongly, as two alike statements could before 0.1.0; the whole file is formatted instead when that happens.
- **Rule subsumption claims no proof for types with fractions.** `$ > 0tfp64` was called SUBSUMED by `$ >= 1tfp64`, though 0.5 breaks it. For `tfp`, `flt` and other types with values between the whole numbers, the check now gives a verified counterexample or says it cannot decide.
- **The rule check says why when it has no answer, and answers more often.** The limits pane showed nothing when the check could not decide. It now shows the reason. A rule made of bounds and excluded points, such as `$ != 0i32`, is decided at any width again.
- **More of 0.1.0's fixes are held by tests:** the workbench refuses quick fixes made for another file, Trace, Compare and `npkdb --trap` pass the no-wildx setting to the compiler, nitpickd keeps its state folder out of the checkout, and the release packager stops at a changed tree.
