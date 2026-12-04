"""Negative cases prove boundary and integrity checks fail closed."""
from pathlib import Path
import tempfile
import re
import subprocess
import unittest
from check_repository import branch_decision_changes, new_decision_errors, delivery_instruction_errors, instruction_files, STYLESHEET, TOKENS, ROOT, INDEX, BRAND, brand_errors, conflict_marker_errors, decision_errors, decision_index, regenerated_index, DECISION_INDEX_HEAD, superseded_mark, module_errors, preload_errors, startup_modules, brand_name_errors, inline_style_errors, control_height_errors, contrast_errors, copy_errors, contrast_ratio, theme_tokens, _resolve, dependency_errors, tls_provider_errors, integration_test_errors, link_errors, manifest_errors, skill_deployment_errors, skill_errors, style_errors, zig_pin_error, tool_version


def package(name, layer, dependencies=()):
    return {"name": name, "manifest_path": f"/workspace/{name}/Cargo.toml",
            "metadata": {"yulius": {"layer": layer}}, "dependencies": list(dependencies)}


class RepositoryContracts(unittest.TestCase):
    def test_domain_cannot_import_adapter_through_renamed_target_dependency(self):
        dep = {"name": "storage", "rename": "db", "path": "/workspace/storage", "kind": "build", "target": "cfg(unix)"}
        self.assertTrue(dependency_errors([package("core", "domain", [dep]), package("storage", "adapter")]))

    def test_adapter_can_depend_on_domain(self):
        dep = {"name": "core", "path": "/workspace/core"}
        self.assertEqual(dependency_errors([package("core", "domain"), package("storage", "adapter", [dep])]), [])

    def test_product_cannot_depend_on_tooling(self):
        dep = {"name": "xtask", "path": "/workspace/xtask", "kind": "dev"}
        self.assertTrue(dependency_errors([package("app", "composition", [dep]), package("xtask", "tooling")]))

    def test_platform_is_a_leaf_every_layer_but_domain_and_contracts_may_use(self):
        dep = {"name": "tls", "path": "/workspace/tls"}
        for layer in ("application", "adapter", "interface", "composition", "tooling"):
            self.assertEqual(dependency_errors([package("tls", "platform"), package("user", layer, [dep])]), [], layer)
        self.assertTrue(dependency_errors([package("tls", "platform"), package("core", "domain", [dep])]))
        self.assertTrue(dependency_errors([package("tls", "platform"), package("api", "contracts", [dep])]))
        inward = {"name": "core", "path": "/workspace/core"}
        self.assertTrue(dependency_errors([package("core", "domain"), package("tls", "platform", [inward])]))

    def test_only_yulius_tls_installs_a_crypto_provider(self):
        install = "let _ = rustls::crypto::ring::default_provider().install_default();\n"
        self.assertEqual(tls_provider_errors({"crates/yulius-tls/src/lib.rs": "x().install_default();\n"}), [])
        self.assertEqual(tls_provider_errors({"crates/yulius/src/serve.rs": "yulius_tls::install_client_provider();\n"}), [])
        errors = tls_provider_errors({"crates/yulius/src/serve.rs": "fn a() {}\n" + install,
                                      "crates/yulius-egress/tests/proxy.rs": install})
        self.assertEqual(len(errors), 2)
        self.assertIn("crates/yulius/src/serve.rs:2", errors[0] + errors[1])
        # A comment that names it is no install.
        self.assertEqual(tls_provider_errors({"crates/a.rs": "// never call install_default() here\n"}), [])

    def test_product_sources_take_providers_from_yulius_tls(self):
        choice = "let p = Arc::new(rustls::crypto::ring::default_provider());\n"
        errors = tls_provider_errors({"crates/yulius-egress/src/ca.rs": choice,
                                      "crates/yulius/src/x.rs": "aws_lc_rs::default_provider()\n"})
        self.assertEqual(len(errors), 2)
        self.assertIn("server_crypto_provider", errors[0])
        # Test servers and clients stand in for peers: they choose their own groups.
        self.assertEqual(tls_provider_errors({"crates/yulius-egress/tests/proxy.rs": choice}), [])
        self.assertEqual(tls_provider_errors({"crates/yulius-tls/src/lib.rs": choice}), [])
        self.assertEqual(tls_provider_errors({"crates/yulius-egress/src/ca.rs":
                                              "yulius_tls::server_crypto_provider()\n"}), [])

    def test_unknown_layer_and_unclassified_path_fail_closed(self):
        self.assertTrue(dependency_errors([package("app", "other")]))
        self.assertTrue(dependency_errors([package("app", "adapter", [{"name": "outside", "path": "/elsewhere"}])]))

    def test_domain_external_io_dependency_rejected(self):
        self.assertTrue(dependency_errors([package("core", "domain", [{"name": "tokio"}])]))

    def test_lint_opt_out_rejected(self):
        manifest = {"package": {"edition": {"workspace": True}, "rust-version": {"workspace": True},
                               "license": {"workspace": True}, "metadata": {"yulius": {"layer": "tooling"}}},
                    "lints": {"workspace": True}}
        self.assertEqual(manifest_errors(manifest, "test"), [])
        manifest["lints"] = {}
        self.assertTrue(manifest_errors(manifest, "test"))

    def test_missing_and_outside_links_rejected_but_web_and_code_ignored(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            doc = root / "doc.md"
            doc.write_text('[bad](absent.md) [outside](../outside.md) [web](https://example.com)\n```\n[example](ignored.md)\n```')
            self.assertEqual(len(link_errors(doc, root)), 2)
            (root / "exists.md").write_text("# Exists")
            doc.write_text("[good](exists.md#heading)")
            self.assertEqual(link_errors(doc, root), [])

    def test_composition_crate_links_its_integration_tests_into_one_binary(self):
        with tempfile.TemporaryDirectory() as tmp:
            tests = Path(tmp) / "tests"
            tests.mkdir()
            (tests / "support").mkdir()
            (tests / "support" / "mod.rs").write_text("")
            for name in ("disk", "cli"):
                (tests / f"{name}.rs").write_text("#[test]\nfn works() {}\n")

            def crate(layer, *files):
                targets = [{"name": "app", "kind": ["lib"], "src_path": f"{tmp}/src/lib.rs"}]
                targets += [{"name": Path(f).stem, "kind": ["test"], "src_path": str(tests / f)} for f in files]
                return {"name": "app", "manifest_path": f"{tmp}/Cargo.toml",
                        "metadata": {"yulius": {"layer": layer}}, "targets": targets}

            per_file = integration_test_errors([crate("composition", "disk.rs", "cli.rs")])
            self.assertEqual(len(per_file), 1)
            self.assertIn("2 integration test binaries", per_file[0])
            self.assertEqual(integration_test_errors([crate("adapter", "disk.rs", "cli.rs")]), [])
            no_target = integration_test_errors([crate("composition")])
            self.assertEqual(len(no_target), 1)
            self.assertIn("tests/main.rs", no_target[0])

            (tests / "main.rs").write_text("mod support;\nmod disk;\n// mod cli;\n/* old:\nmod cli;\n*/\n")
            stray = integration_test_errors([crate("composition", "main.rs")])
            self.assertEqual(len(stray), 1)
            self.assertIn("tests/cli.rs", stray[0])
            (tests / "main.rs").write_text("mod support;\n#[cfg(unix)] pub(crate) mod disk;\n#[cfg(unix)]\nmod cli;\n")
            self.assertEqual(integration_test_errors([crate("composition", "main.rs")]), [])

            (tests / "flows").mkdir()
            (tests / "flows" / "main.rs").write_text("#[test]\nfn works() {}\n")
            directory = integration_test_errors([crate("composition", "main.rs")])
            self.assertEqual(len(directory), 1)
            self.assertIn("tests/flows/main.rs", directory[0])

    def test_instructions_never_tell_an_agent_to_merge_by_hand_or_promote(self):
        # SPEC-483 DOC-002: Yulius refuses a hand merge and only a person promotes (ADR-0110).
        # The bad lines include the wording AGENTS.md and the PR template had before slice 27.
        bad = {
            "gh pr merge 12 --squash --match-head-commit abc": "gh pr merge",
            "If delivery_merge is refused, run `gh pr merge 12 --squash`.": "gh pr merge",
            "Then the agent self-merges after checks pass.": "self-merges",
            "squash-merge your own PR once green": "squash-merge your own",
            "   then **squash-merges their own PR**. No reviewer approval": "squash-merges their own",
            "Author self-review + passing checks → squash PR to dev": "Author self-review",
            "- Change PR: typed branch → dev, squash merge by its author after checks pass.": "merge by its author",
            "promote only when the task asks for a release": "promote only when the task asks",
            "Promote when the user asks.": "Promote when the user asks",
            # As AGENTS.md had it, wrapped: the rule reads a paragraph, not a line.
            "Promotion (merge-commit PR dev → main, then verify\npost-merge main) happens only when a task asks for a release (F 2026-10-12).": "a task asks",
            "then fix/revert through `dev` and promote.": "and promote",
            "Poll live run IDs until the checks pass.": "Poll live run",
            "gh pr checks <number> --required --watch": "gh pr checks",
            "## Is a hand merge allowed? No\n`gh pr merge 12 --squash`": "gh pr merge",
            # A wrapped line that starts with an issue number is no heading.
            "Promote the release\n#465 when the task asks for it.": "the task asks",
        }
        for line, word in bad.items():
            errors = delivery_instruction_errors(line, "AGENTS.md")
            self.assertEqual(len(errors), 1, line)
            self.assertIn(word, errors[0], line)
        fine = [
            "Merging by hand (`gh pr merge`) is refused: it skips the queue.",
            "Never merge by hand (`gh pr merge` is refused).",
            "Promotion (dev -> main) is a person's, on the CD page.",
            "Do not promote when the task asks.",
            "To wait, start `yulius wait` in the background; never poll.",
            "Yulius squash-merges the pull request on green.",
            "Features and fixes are **squash-merged** into the integration branch.",
            "when your task needs one, ask a person (in Yulius: `needs_you`) and finish the rest.",
            "Promotion is not an agent's, even when the user asks.",
            "Promotion is a person's: when a task asks for it, it asks with needs_you.",
            # SPEC-483 slice 28: a heading, a table row and a fence line end their block.
            "## Promote\nwhen the task asks for it, open needs_you.",
            "| promote | a person |\n| deploy dev | when the task asks |",
            "```text\npromote\n```\nwhen the task asks, say so.",
            "```sh\necho promote it\necho when the task asks\n```",
        ]
        for line in fine:
            self.assertEqual(delivery_instruction_errors(line, "AGENTS.md"), [], line)

    def test_every_instruction_file_is_scanned_once(self):
        # SPEC-483 DOC-002: the files an agent follows, each once.
        files = instruction_files()
        names = {str(path.relative_to(ROOT)) for path in files}
        for name in ["AGENTS.md", "docs/engineering/git.md", ".apm/skills/yulius-review/SKILL.md",
                     "catalog/workflows/feature.md", "catalog/skills/yulius/delivery-pipeline/SKILL.md",
                     ".ai/templates/spec.md", ".github/pull_request_template.md"]:
            self.assertIn(name, names)
        self.assertTrue(any(n.startswith("catalog/automations/") for n in names))
        self.assertEqual(len(files), len(set(files)))

    def test_skill_directory_must_match_name(self):
        with tempfile.TemporaryDirectory() as tmp:
            directory = Path(tmp) / "sample-skill"
            directory.mkdir()
            skill = directory / "SKILL.md"
            skill.write_text("---\nname: sample-skill\ndescription: Do the thing. Use for sample work.\n---\nInstructions.\n")
            self.assertEqual(skill_errors(skill), [])
            skill.write_text(skill.read_text().replace("name: sample-skill", "name: wrong"))
            self.assertTrue(skill_errors(skill))

    def test_two_decision_records_cannot_share_a_number(self):
        with tempfile.TemporaryDirectory() as tmp:
            decisions = Path(tmp)
            (decisions / "0006-first.md").write_text("# 0006. First\n")
            (decisions / "0007-second.md").write_text("# 0007. Second\n")
            (decisions / "README.md").write_text(decision_index(decisions))
            self.assertEqual(decision_errors(decisions), [])
            (decisions / "0007-parallel.md").write_text("# 0007. Parallel\n")
            (decisions / "README.md").write_text(decision_index(decisions))
            errors = decision_errors(decisions)
            self.assertEqual(len(errors), 1)
            self.assertTrue("0007-parallel.md" in errors[0] and "0007-second.md" in errors[0], errors)
            # Regenerating lists both, so only the collision is reported until one is renumbered.
            (decisions / "README.md").write_text(regenerated_index((decisions / "README.md").read_text(), decisions))
            self.assertEqual(decision_errors(decisions), errors)
            # A renumbered record whose title kept the old number is caught too.
            (decisions / "0007-parallel.md").rename(decisions / "0008-parallel.md")
            (decisions / "README.md").write_text(decision_index(decisions))
            errors = decision_errors(decisions)
            self.assertEqual(len(errors), 1)
            self.assertIn("0008-parallel.md", errors[0])
            (decisions / "0008-parallel.md").write_text("# 0008. Parallel\n")
            (decisions / "notes.md").write_text("# Notes\n")
            (decisions / "README.md").write_text(decision_index(decisions))
            errors = decision_errors(decisions)
            self.assertEqual(len(errors), 1)
            self.assertIn("NNNN-<slug>.md", errors[0])
        self.assertEqual(decision_errors(ROOT / "docs/decisions"), [])

    def test_the_decision_index_is_generated_from_titles_and_status(self):
        with tempfile.TemporaryDirectory() as tmp:
            decisions = Path(tmp)
            (decisions / "0007-later.md").write_text(
                "# 0007. Later choice\n\n## Status\n\nAccepted; superseded in part on 2026-11-19 by\n[ADR-0009](0009-x.md).\n\n## Context\n")
            (decisions / "0006-first.md").write_text(
                "# 0006. First choice\n\n## Status\n\nSuperseded by [0007](0007-later.md) on 2026-11-20.\n")
            (decisions / "0008-plain.md").write_text("# 0008. Plain\n\n## Status\n\nAccepted. Specified in SPEC-1.\n")
            (decisions / "0005-gone.md").write_text("# 0005. Gone\n\n## Status\n\nSuperseded on 2026-11-26: the index is generated.\n")
            index = decision_index(decisions)
            entries = [line for line in index.splitlines() if line.startswith("- [")]
            self.assertEqual(entries, [
                "- [0005](0005-gone.md): Gone (superseded)",
                "- [0006](0006-first.md): First choice (superseded by 0007)",
                "- [0007](0007-later.md): Later choice (partly superseded by 0009)",
                "- [0008](0008-plain.md): Plain",
            ])
            self.assertIn("--decision-index", index)

    def test_regenerating_keeps_the_committed_order(self):
        with tempfile.TemporaryDirectory() as tmp:
            decisions = Path(tmp)
            for number in ("0006", "0007", "0008", "0009"):
                (decisions / f"{number}-r.md").write_text(f"# {number}. R{number}\n")
            head = DECISION_INDEX_HEAD
            current = head + "- [0006](0006-r.md): R0006\n- [0008](0008-r.md): R0008\n- [0007](0007-r.md): Old\n- [0005](0005-gone.md): Gone\n"
            self.assertEqual(regenerated_index(current, decisions), head
                             + "- [0006](0006-r.md): R0006\n- [0008](0008-r.md): R0008\n- [0007](0007-r.md): R0007\n- [0009](0009-r.md): R0009\n")
            self.assertEqual(regenerated_index("", decisions), decision_index(decisions))

    def test_a_regeneration_on_an_unsorted_base_meets_an_older_branch(self):
        # Review round 2 of #1789: A and B land in the order B, A; C regenerates on that dev to add
        # its record while E, branched before both, lands by union. C's merge candidate stays valid.
        with tempfile.TemporaryDirectory() as tmp:
            decisions = Path(tmp) / "decisions"
            decisions.mkdir()
            line = lambda n: f"- [{n}]({n}-r.md): R{n}\n"
            for number in ("0006", "0007", "0008"):
                (decisions / f"{number}-r.md").write_text(f"# {number}. R{number}\n")
            head = DECISION_INDEX_HEAD
            dev0 = head + line("0006")
            dev1 = dev0 + line("0008") + line("0007")
            older = dev0 + line("0010")
            files = {}
            def union(ours, base, theirs):
                for name, text in (("ours", ours), ("base", base), ("theirs", theirs)):
                    files[name] = Path(tmp) / name
                    files[name].write_text(text)
                return subprocess.run(["git", "merge-file", "--union", "-p", files["ours"], files["base"], files["theirs"]],
                                      capture_output=True, text=True, check=True).stdout
            dev2 = union(older, dev0, dev1)  # the train checks out the branch and merges dev into it
            (decisions / "0009-r.md").write_text("# 0009. R0009\n")
            branch = regenerated_index(dev1, decisions)
            (decisions / "0010-r.md").write_text("# 0010. R0010\n")
            for ours, theirs in ((branch, dev2), (dev2, branch)):
                merged = union(ours, dev1, theirs)
                (decisions / "README.md").write_text(merged)
                self.assertEqual(decision_errors(decisions), [], merged)

    def test_superseded_marks_follow_the_records_status(self):
        cases = {
            "Superseded on 2026-11-21 by [ADR-0444](x.md). Originally accepted.": " (superseded by 0444)",
            "Superseded by [ADR-0289](x.md) for the model; the rest stands.": " (partly superseded by 0289)",
            "Superseded on 2026-11-21 for delivery campaigns by [ADR-0439](x.md).": " (partly superseded by 0439)",
            "Accepted. Its rule is superseded for Codex by\n[ADR-0355](x.md).": " (partly superseded by 0355)",
            "Accepted. [SPEC-1](s.md) [ADR-0457](x.md) supersedes this decision: now Opus.": " (superseded by 0457)",
            "Accepted. [ADR-0422](a.md) supersedes the draw. [ADR-0426](b.md) supersedes the select.":
                " (partly superseded by 0422, 0426)",
            "Accepted. On 2026-11-21, [ADR-0439](x.md) superseded the clause.": " (partly superseded by 0439)",
            "Accepted. Amends [0100](a.md), itself superseded by [0200](b.md).": "",
            "Accepted. Supersedes the effort of [ADR-0289](x.md).": "",
            "Superseded on 2026-11-26: the index is generated.": " (superseded)",
        }
        for status, mark in cases.items():
            self.assertEqual(superseded_mark(status), mark, status)

    def test_a_missing_or_stale_index_names_the_command(self):
        with tempfile.TemporaryDirectory() as tmp:
            decisions = Path(tmp)
            (decisions / "0006-first.md").write_text("# 0006. First\n")
            self.assertEqual(decision_errors(decisions), [f"{decisions}/README.md: missing; run python3 scripts/check_repository.py --decision-index"])
            (decisions / "README.md").write_text(decision_index(decisions))
            (decisions / "0007-second.md").write_text("# 0007. Second\n")
            index = decision_index(decisions)
            for stale in (index.replace("- [0007](0007-second.md): Second\n", ""),
                          index + "- [0007](0007-second.md): Second\n",
                          index.replace(": Second", ": Old title")):
                (decisions / "README.md").write_text(stale)
                errors = decision_errors(decisions)
                self.assertEqual(len(errors), 1, stale)
                self.assertIn("is stale", errors[0])
                self.assertIn("--decision-index", errors[0])
            (decisions / "README.md").write_text(index)
            self.assertEqual(decision_errors(decisions), [])

    def test_two_branches_that_each_add_a_record_merge_in_either_order(self):
        # Yulius merges the index with Git's union driver (the clone's info/attributes): each
        # branch's new line survives in the order of the side checked out, and the check passes.
        with tempfile.TemporaryDirectory() as tmp:
            decisions = Path(tmp) / "decisions"
            decisions.mkdir()
            (decisions / "0006-base.md").write_text("# 0006. Base\n")
            base = decision_index(decisions)
            (decisions / "0007-left.md").write_text("# 0007. Left\n")
            left = decision_index(decisions)
            (decisions / "0007-left.md").unlink()
            (decisions / "0008-right.md").write_text("# 0008. Right\n")
            right = decision_index(decisions)
            (decisions / "0007-left.md").write_text("# 0007. Left\n")
            sides = {name: Path(tmp) / name for name in ("base", "left", "right")}
            for name, text in (("base", base), ("left", left), ("right", right)):
                sides[name].write_text(text)
            for ours, theirs in (("left", "right"), ("right", "left")):
                merged = subprocess.run(["git", "merge-file", "--union", "-p", sides[ours], sides["base"], sides[theirs]],
                                        capture_output=True, text=True, check=True).stdout
                (decisions / "README.md").write_text(merged)
                self.assertEqual(decision_errors(decisions), [], merged)

    def test_a_new_decision_names_two_rejected_alternatives(self):
        adr = "# 0009. Choice\n\n## Alternatives\n\n- Keep it: {}\n\n## Consequences\n\n- One\n- Two\n"
        one = {"docs/decisions/0009-choice.md": adr.format("too slow.")}
        errors = new_decision_errors(one, ["src/lib.rs"])
        self.assertEqual(len(errors), 1)
        self.assertIn("at least two", errors[0])
        for second in ("too slow.\n- Write it: no reader.", "too slow.\n* Write it: no reader.",
                       "too slow.\n2. Write it: no reader."):
            self.assertEqual(new_decision_errors({"docs/decisions/0009-choice.md": adr.format(second)},
                                                 ["src/lib.rs"]), [])

    def test_a_branch_adds_at_most_one_decision(self):
        adr = "# {0}. Choice\n\n## Alternatives\n\n- A: no.\n- B: no.\n"
        two = {f"docs/decisions/{n}-choice.md": adr.format(n) for n in ("0009", "0010")}
        errors = new_decision_errors(two, ["src/lib.rs"])
        self.assertEqual(len(errors), 1)
        self.assertIn("one decision record", errors[0])
        self.assertEqual(new_decision_errors({}, ["src/lib.rs"]), [])

    def test_a_web_ui_only_change_records_no_decision(self):
        added = {"docs/decisions/0009-choice.md": "# 0009. Choice\n\n## Alternatives\n\n- A: no.\n- B: no.\n"}
        web = ["crates/yulius-server/web/assets/styles.css", "docs/product.md", *added]
        errors = new_decision_errors(added, web)
        self.assertEqual(len(errors), 1)
        self.assertIn("web UI", errors[0])
        self.assertEqual(len(new_decision_errors(added, [*web, "e2e/tests/menus.e2e.ts"])), 1)
        self.assertEqual(new_decision_errors(added, [*web, "crates/yulius-app/src/lib.rs"]), [])
        self.assertEqual(new_decision_errors(added, ["docs/product.md", *added]), [])

    def test_branch_decision_changes_compare_with_the_integration_base(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            git = lambda *args: subprocess.run(["git", "-c", "user.name=t", "-c", "user.email=t@t", *args],
                                               cwd=root, check=True, capture_output=True, text=True)
            git("init", "-q", "-b", "dev")
            (root / "docs/decisions").mkdir(parents=True)
            (root / "docs/decisions/0001-old.md").write_text("# 0001. Old\n")
            (root / "old.rs").write_text("fn moved() {}\n" * 20)
            git("add", ".")
            git("commit", "-qm", "base")
            self.assertIsNone(branch_decision_changes(root, "dev"))
            git("update-ref", "refs/remotes/origin/dev", "HEAD")
            self.assertEqual(branch_decision_changes(root, "dev"), ({}, []))
            (root / "docs/decisions/0002-new.md").write_text("# 0002. New\n")
            (root / "app.js").write_text("1\n")
            git("add", "app.js")
            git("mv", "old.rs", "new.rs")
            git("commit", "-qm", "branch")
            (root / "docs/decisions/0001-old.md").write_text("# 0001. Old, refined\n")
            added, changed = branch_decision_changes(root, "dev")
            self.assertEqual(added, {"docs/decisions/0002-new.md": "# 0002. New\n"})
            self.assertEqual(sorted(changed), ["app.js", "docs/decisions/0001-old.md", "docs/decisions/0002-new.md",
                                               "new.rs", "old.rs"])
            # A merge candidate stacks several members on origin/dev: each was checked on its own.
            git("add", "-A")
            git("commit", "-qm", "member one")
            git("update-ref", "refs/remotes/origin/dev", "HEAD")
            for n in ("0003", "0004"):
                (root / f"docs/decisions/{n}-member.md").write_text(f"# {n}. Member\n")
                git("add", ".")
                git("commit", "-qm", f"member {n}")
            self.assertEqual(len(branch_decision_changes(root, "dev")[0]), 2)
            self.assertIsNone(branch_decision_changes(root, "dev", "train/abc"))
            self.assertIsNotNone(branch_decision_changes(root, "dev", "pr/1770"))



class ToolVersionTests(unittest.TestCase):
    def test_a_tool_that_runs_only_as_a_cargo_subcommand_is_asked_as_one(self):
        # cargo-mutants refuses a bare `--version` (SPEC-493 fix 8).
        with tempfile.TemporaryDirectory() as tmp:
            tool = Path(tmp) / "cargo-x"
            tool.write_text('#!/bin/sh\n[ "$1" = x ] && echo "cargo-x 1.2.3" && exit 0\nexit 1\n')
            tool.chmod(0o755)
            self.assertEqual(tool_version(tool, "cargo-x"), "cargo-x 1.2.3")
            plain = Path(tmp) / "cargo-y"
            plain.write_text('#!/bin/sh\necho "cargo-y 4.5.6"\n')
            plain.chmod(0o755)
            self.assertEqual(tool_version(plain, "cargo-y"), "cargo-y 4.5.6")


class StyleContracts(unittest.TestCase):

    def test_skill_description_must_say_when_to_use_it(self):
        with tempfile.TemporaryDirectory() as tmp:
            directory = Path(tmp) / "sample-skill"
            directory.mkdir()
            skill = directory / "SKILL.md"
            skill.write_text("---\nname: sample-skill\ndescription: Does the thing.\n---\nInstructions.\n")
            self.assertTrue(any("Use when" in e for e in skill_errors(skill)))
            skill.write_text(skill.read_text().replace("Does the thing.", "Does the thing, use it often."))
            self.assertTrue(skill_errors(skill))

    def test_skill_body_over_the_limit_must_move_detail_to_references(self):
        with tempfile.TemporaryDirectory() as tmp:
            directory = Path(tmp) / "sample-skill"
            directory.mkdir()
            skill = directory / "SKILL.md"
            head = "---\nname: sample-skill\ndescription: Do it. Use for sample work.\n---\n"
            skill.write_text(head + "line\n" * 200)
            self.assertEqual(skill_errors(skill), [])
            skill.write_text(head + "line\n" * 201)
            self.assertTrue(any("references/" in e for e in skill_errors(skill)))

    def deployed(self, tmp):
        source, target = Path(tmp) / "src", Path(tmp) / "out"
        (source / "a").mkdir(parents=True)
        (source / "a/SKILL.md").write_text("one")
        (target / "a").mkdir(parents=True)
        (target / "a/SKILL.md").write_text("one")
        return source, target

    def test_deployed_skills_equal_their_sources(self):
        with tempfile.TemporaryDirectory() as tmp:
            source, target = self.deployed(tmp)
            self.assertEqual(skill_deployment_errors(source, [target]), [])

    def test_hand_edited_missing_and_extra_deployed_files_are_drift(self):
        with tempfile.TemporaryDirectory() as tmp:
            source, target = self.deployed(tmp)
            (target / "a/SKILL.md").write_text("edited")
            self.assertTrue(any("a/SKILL.md" in e for e in skill_deployment_errors(source, [target])))
            (target / "a/SKILL.md").unlink()
            self.assertTrue(any("missing" in e for e in skill_deployment_errors(source, [target])))
            (target / "a/SKILL.md").write_text("one")
            (target / "b").mkdir()
            (target / "b/SKILL.md").write_text("x")
            self.assertTrue(any("not in .apm/skills" in e for e in skill_deployment_errors(source, [target])))

    def test_tokens_and_scales_pass(self):
        css = ".a { color: var(--text); background: var(--surface); box-shadow: var(--shadow); font-size: var(--fs); line-height: var(--lh); border-radius: var(--radius); padding: 4px 12px; gap: 8px; margin-top: 1px; font-weight: 600; white-space: nowrap; }"
        self.assertEqual(style_errors(css), [])

    def test_literal_type_values_rejected(self):
        for rule in ("font-size: 14px", "line-height: 1.45", "font-family: Arial", "font-weight: 700", "font: 600 12px/1.4 system-ui"):
            with self.subTest(rule=rule):
                self.assertTrue(style_errors(f".a {{ {rule}; }}"))

    def test_off_scale_radius_and_spacing_rejected(self):
        for rule in ("border-radius: 8px", "padding: 10px", "gap: 14px", "margin: 0 18px", "transition: opacity .15s", "transition: width 0.3s ease", "z-index: 999"):
            with self.subTest(rule=rule):
                self.assertTrue(style_errors(f".a {{ {rule}; }}"))

    def test_colour_literals_rejected(self):
        for rule in ("color: #fff", "background: rgba(0, 0, 0, 0.5)", "border-color: hsl(10 50% 50%)", "fill: white", "--x: #123456"):
            with self.subTest(rule=rule):
                self.assertTrue(style_errors(f".a {{ {rule}; }}"))

    def test_shipped_stylesheet_follows_the_scales(self):
        self.assertEqual(style_errors((ROOT / STYLESHEET).read_text()), [])


class ContrastContracts(unittest.TestCase):
    def test_wcag_ratio_matches_reference_values(self):
        self.assertAlmostEqual(contrast_ratio((0, 0, 0, 1), (255, 255, 255, 1)), 21.0, places=2)
        self.assertAlmostEqual(contrast_ratio((118, 118, 118, 1), (255, 255, 255, 1)), 4.54, places=2)

    def test_tokens_resolve_through_var_and_color_mix(self):
        env = theme_tokens(":root { --brand: #4c9dff; } :root, [data-theme=\"dark\"] { --accent: var(--brand); } :root { --soft: color-mix(in srgb, var(--accent) 14%, transparent); }")["dark"]
        r, g, b, a = _resolve("--soft", env)
        self.assertEqual((round(r), round(g), round(b), round(a, 2)), (76, 157, 255, 0.14))

    def test_low_contrast_role_is_reported_per_theme(self):
        # A pale --text-faint in the light theme only (whatever the palette): reported for [light].
        tokens = (ROOT / TOKENS).read_text()
        light = tokens.index('[data-theme="light"]')
        css = tokens[:light] + re.sub(r"--text-faint: [^;]+;", "--text-faint: #c0c4cc;", tokens[light:], count=1)
        self.assertTrue(any("[light]: --text-faint" in e for e in contrast_errors(css)))

    def test_shipped_tokens_meet_contrast(self):
        self.assertEqual(contrast_errors((ROOT / TOKENS).read_text()), [])


class CopyTests(unittest.TestCase):
    def test_requirement_ids_in_strings(self):
        self.assertEqual(copy_errors("toast('Merged (GIT-002).');"), ["web script:1: requirement ID in a user-visible string; say it in words"])
        self.assertEqual(copy_errors("// GIT-002: merges are human actions\n/* SPEC-001 §6.2 */\nconst a = 'Merged';"), [])



class BrandTests(unittest.TestCase):
    def test_index_follows_brand_and_tokens(self):
        index, brand, tokens = ((ROOT / path).read_text() for path in (INDEX, BRAND, TOKENS))
        self.assertEqual(brand_errors(index, brand, tokens), [])
        renamed = brand.replace("name: 'Yulius'", "name: 'Acme'")
        self.assertEqual(sorted(e.split(": ")[1].split(" ")[0] for e in brand_errors(index, renamed, tokens)), ["noscript", "title"])
        restyled = brand.replace("markStyle: 'fill'", "markStyle: 'stroke'")
        self.assertTrue(any(": icon " in e for e in brand_errors(index, restyled, tokens)))
        recoloured = tokens.replace("--brand-mark: var(--text);", "--brand-mark: var(--accent);")
        self.assertTrue(any(": icon " in e for e in brand_errors(index, brand, recoloured)))



class InlineStyleTests(unittest.TestCase):
    def test_only_computed_values_inline(self):
        self.assertEqual(inline_style_errors("h('i', { style: { width: `${pct}%`, '--cols': String(n), color: 'var(--ok)' } })"), [])
        self.assertTrue(inline_style_errors("h('i', { style: { maxWidth: '640px' } })"))
        self.assertTrue(inline_style_errors("h('i', { style: { color: '#ff0000' } })"))



class ControlHeightTests(unittest.TestCase):
    def test_controls_use_tokens(self):
        self.assertEqual(control_height_errors(".btn { height: var(--control-md); } .tab-dot { height: 7px; } .btn.busy::after { height: 12px; }"), [])
        self.assertTrue(control_height_errors(".ed-tab { height: 30px; }"))
        self.assertEqual(control_height_errors((ROOT / STYLESHEET).read_text()), [])



class BrandNameTests(unittest.TestCase):
    def test_name_only_from_brand(self):
        self.assertTrue(brand_name_errors("toast('Cannot reach the Acme server.');", "Acme"))
        self.assertEqual(brand_name_errors("headers['X-Acme-CSRF'] = t; // Acme notes\ntoast(`${BRAND.name} restarted`);", "Acme"), [])



class BypassTests(unittest.TestCase):
    def test_closed_bypasses(self):
        for rule in ("color: var(--x, #f00)", "background: crimson", "border-color: Cyan", "animation: spin 1s linear", "color: color(display-p3 1 0 0)"):
            self.assertTrue(style_errors(f".a {{ {rule}; }}"), rule)
        self.assertEqual(style_errors(".a { color: var(--text); border-color: transparent; animation: spin var(--duration-spin) linear infinite; }"), [])
        self.assertTrue(inline_style_errors("el.style.color = '#ff0000';"))
        self.assertTrue(inline_style_errors("el.style.setProperty('width', '640px');"))
        self.assertEqual(inline_style_errors("el.style.width = `${pct}%`; el.style.opacity = '0.6';"), [])
        css = (ROOT / TOKENS).read_text().replace('[data-theme="light"]', "[data-theme=light]")
        self.assertIn("light", theme_tokens(css))



START, BASE, SEPARATOR, END = "<" * 7, "|" * 7, "=" * 7, ">" * 7


class ConflictMarkerTests(unittest.TestCase):
    """Markers are built here so this file never holds a marker line itself (#364)."""

    def test_each_marker_fails_with_file_and_line(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "docs").mkdir()
            (root / "docs/api.md").write_text(f"# API\n{START} HEAD\nours\n{BASE} base\nbase\n{SEPARATOR}\ntheirs\n{END} origin/dev\n")
            (root / "clean.md").write_text("# API\nours\n")
            errors = conflict_marker_errors(root, ["docs/api.md", "clean.md"])
            self.assertEqual([e.split(": ")[0] for e in errors], ["docs/api.md:2", "docs/api.md:4", "docs/api.md:6", "docs/api.md:8"])
            self.assertTrue(all("unresolved merge conflict marker" in e for e in errors))
            (root / "bare.js").write_text(f"{START}\n{END}\n")
            self.assertEqual(len(conflict_marker_errors(root, ["bare.js"])), 2)

    def test_crlf_marker_fails(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "a.toml").write_bytes(f"a = 1\r\n{SEPARATOR}\r\nb = 2\r\n".encode())
            self.assertEqual([e.split(": ")[0] for e in conflict_marker_errors(root, ["a.toml"])], ["a.toml:2"])

    def test_lookalikes_pass(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "a.md").write_text(f"text {START} HEAD\n {SEPARATOR}\n{'=' * 8}\n{'<' * 8} x\n{SEPARATOR} heading\n{END}x\n")
            self.assertEqual(conflict_marker_errors(root, ["a.md"]), [])

    def test_vendored_binary_and_missing_files_are_skipped(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            vendored = "crates/yulius-server/web/assets/vendor/lib.js"
            (root / vendored).parent.mkdir(parents=True)
            (root / vendored).write_text(f"{START} HEAD\n")
            (root / "image.png").write_bytes(f"\0\n{SEPARATOR}\n".encode())
            (root / "sub").mkdir()
            (root / "link.js").symlink_to(root / vendored)
            self.assertEqual(conflict_marker_errors(root, [vendored, "image.png", "gone.md", "sub", "link.js"]), [])

    def test_a_file_listed_once_per_merge_stage_is_reported_once(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "f.md").write_text(f"{START} HEAD\n")
            self.assertEqual(len(conflict_marker_errors(root, ["f.md", "f.md", "f.md"])), 1)


class ModuleTests(unittest.TestCase):
    def test_imports_match_exports(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "a.js").write_text("export function used() {}\nexport const other = 1;\n")
            (root / "a.js").write_text("export function used() {}\nexport const other = 1;\nexport const spread = {};\n")
            (root / "b.js").write_text("import { used, missing, other, spread } from './a.js';\nused();\nconst x = { ...spread };\nx.other = 2;\n")
            errors = module_errors(root, root)
            self.assertTrue(any("missing" in e and "does not export" in e for e in errors))
            self.assertTrue(any("other" in e and "never uses" in e for e in errors))
        self.assertEqual(module_errors((ROOT / STYLESHEET).parent), [])

    def test_preloads_follow_static_imports(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "pages").mkdir()
            (root / "app.js").write_text("import { a } from './a.js';\nimport './pages/p.js';\nconst lazy = () => import('./lazy.js');\n")
            (root / "a.js").write_text("// pages/*.js are pages\nexport { b } from './b.js';\n// import { x } from './commented.js';\nexport const a = 1; /* note */\n")
            (root / "b.js").write_text("export const b = 2;\n")
            (root / "pages" / "p.js").write_text("import { a } from '../a.js';\n")
            (root / "lazy.js").write_text("export const z = 0;\n")
            self.assertEqual(startup_modules(root), ["/assets/a.js", "/assets/pages/p.js", "/assets/b.js"])
            good = '<link rel="modulepreload" href="/assets/a.js">\n<link rel="modulepreload" href="/assets/pages/p.js">\n<link rel="modulepreload" href="/assets/b.js">\n'
            self.assertEqual(preload_errors(good, root), [])
            self.assertTrue(preload_errors(good.replace("/assets/b.js", "/assets/lazy.js"), root))
        self.assertEqual(preload_errors((ROOT / INDEX).read_text(), (ROOT / STYLESHEET).parent), [])


class ZigPin(unittest.TestCase):
    PINS = {"version": "0.17.0", "x86_64-linux": "0" * 64}

    def test_an_unpinned_upper_case_machine_is_named_as_bootstrap_names_it(self):
        error = zig_pin_error("RISCV64", self.PINS)
        self.assertIn("No pinned zig for riscv64-linux in .config/tools.toml", error)
        self.assertNotIn("RISCV64", error)

    def test_a_pinned_machine_has_no_error(self):
        self.assertIsNone(zig_pin_error("AMD64", self.PINS))


if __name__ == "__main__":
    unittest.main()
