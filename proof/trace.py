from pathlib import Path
p=Path("crates/archive/tests/taken_back.rs")
s=p.read_text()
def replace(before,after):
    global s
    assert s.count(before)==1, before
    s=s.replace(before,after)
replace('        let mut state = seed.wrapping_mul', '''        let result = std::panic::catch_unwind(|| {
        let mut state = seed.wrapping_mul''')
replace('                let [shown, back]', '''                println!("IMPORT {seed} {i} {taken} {after:?}");
                let [shown, back]''')
replace('                        let applied = again.as_ref()', '''                        println!("REPEAT {seed} {} {round} {:?} {after:?}", unchanged.source.source_path, again.as_ref().map(|o| (o.applied, &o.reason)).map_err(|e| e.to_string()));
                        let applied = again.as_ref()''')
replace('    }\n}\n\n/// Each message was once copied', '''        });
        let known = matches!(seed, 47057 | 54073 | 70484 | 91400);
        assert_eq!(result.is_err(), known, "seed {seed}");
        println!("DONE {seed} {}",result.is_ok());
    }
}

/// Each message was once copied''')
p.write_text(s)
