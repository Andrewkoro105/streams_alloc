use arbitrary::{Arbitrary, Unstructured};
use std::alloc::Layout;
use std::cell::RefCell;
use std::sync::Once;
use streams_alloc::{StreamLayout, StreamsAlloc, StreamsAllocator}; // замените на имя вашего крейта

thread_local! {
    static CURRENT_OPS: RefCell<String> = const { RefCell::new(String::new()) };
}

static INIT_HOOK: Once = Once::new();

// Берем небольшой размер стрима (16 МБ), чтобы фаззер мог быстро дойти до stream.end
// и протестировать закольцовывание (wrap-around) и обход занятых блоков в RangeSet.
const TEST_STREAM_SIZE: usize = 16 * 1024 * 1024;
const STREAMS_COUNT: usize = 2;

// Делаем инстанс статическим, чтобы не вызывать reserve() на каждой итерации фаззера,
// но гарантируем полный dealloc() всех блоков в конце каждого прогона.
//static ALLOC: StreamsAlloc<STREAMS_COUNT, TEST_STREAM_SIZE, 4, 2> = StreamsAlloc::new();

#[derive(Debug, Arbitrary)]
enum Op {
    Alloc {
        stream: u8,
        // Ограничиваем размер и выравнивание разумными пределами
        size_idx: u16,
        align_shift: u8,
        fill_byte: u8,
    },
    Dealloc {
        index: u16,
    },
    VerifyAndRewrite {
        index: u16,
        new_byte: u8,
    },
}

struct LiveAllocation {
    ptr: *mut u8,
    layout: StreamLayout,
    expected_byte: u8,
}

const LOG: bool = false;

use afl::fuzz;

fn main() {
    fuzz!(|data: &[u8]| {
        let ALLOC: StreamsAlloc<STREAMS_COUNT, TEST_STREAM_SIZE, 4, 2> = StreamsAlloc::new();
        INIT_HOOK.call_once(|| {
            let prev_hook = std::panic::take_hook();
            std::panic::set_hook(Box::new(move |info| {
                CURRENT_OPS.with(|ops| {
                    eprintln!("\n=== FAILED OPS ===\n{}\n==================", ops.borrow());
                });
                prev_hook(info); // Важно вызвать стандартный хук libFuzzer, чтобы сохранился артефакт!
            }));
        });

        let mut u = Unstructured::new(data);
        let Ok(ops) = Vec::<Op>::arbitrary(&mut u) else {
            return;
        };
        let ops: Vec<Op> = ops.into_iter().take(500).collect();

        // Сохраняем отладочное представление текущего прогона (форматируется лениво при панике, если хранить сами Op)
        CURRENT_OPS.with(|cell| {
            *cell.borrow_mut() = format!("{ops:#?}");
        });

        let mut live: Vec<LiveAllocation> = Vec::new();

        for (i, op) in ops.into_iter().take(500).enumerate() {
            if LOG {
                println!("\n{i}: {op:?}");
            }
            match op {
                Op::Alloc {
                    stream,
                    size_idx,
                    align_shift,
                    fill_byte,
                } => {
                    // Выравнивание: 1, 2, 4, 8, 16, 32, 64, 128, 256, 512, 1024, 2048, 4096
                    // Важно: ваш аллокатор отклоняет/крутит цикл, если align больше block_size - meta_data_len
                    let align = 1usize << (align_shift % 12); // до 2048 байт

                    // Генерируем как мелкие объекты (< threshold), так и крупные (>= threshold)
                    let size = match size_idx % 4 {
                        0 => (size_idx as usize % 64) + 1,       // 1..64 байт
                        1 => (size_idx as usize % 4096) + 64,    // 64..4160 байт
                        _ => (size_idx as usize % 16384) + 4096, // 4КБ..20КБ (триггерит real_size)
                    };

                    let Ok(layout) = Layout::from_size_align(size, align) else {
                        continue;
                    };

                    let stream_id = if stream % 5 == 0 {
                        None // Проверяем системный fallback
                    } else {
                        Some((stream as usize) % STREAMS_COUNT)
                    };

                    let stream_layout = StreamLayout { layout, stream_id };

                    if LOG {
                        println!("{i}: {stream_layout:?}");
                    }
                    unsafe {
                        let ptr = ALLOC.alloc(stream_layout);
                        assert!(!ptr.is_null(), "Returned null pointer");
                        assert_eq!(
                            ptr.addr() % align,
                            0,
                            "Alignment violation: ptr={ptr:?}, align={align}"
                        );

                        // Проверяем, что новый блок не пересекается ни с одним живым блоком
                        let new_start = ptr.addr();
                        let new_end = new_start + size;
                        for existing in &live {
                            let ex_start = existing.ptr.addr();
                            let ex_end = ex_start + existing.layout.layout.size();
                            assert!(
                            new_end <= ex_start || new_start >= ex_end,
                            "Memory overlap detected! New: {new_start:#x}..{new_end:#x}, Existing: {ex_start:#x}..{ex_end:#x}"
                        );
                        }

                        // Заполняем память паттерном (если упадет SIGSEGV — значит страница не закоммичена)
                        if size > 0 {
                            ptr.write_bytes(fill_byte, size);
                        }

                        live.push(LiveAllocation {
                            ptr,
                            layout: StreamLayout { layout, stream_id },
                            expected_byte: fill_byte,
                        });
                    }
                }

                Op::Dealloc { index } => {
                    if live.is_empty() {
                        continue;
                    }
                    let idx = (index as usize) % live.len();
                    let item = live.swap_remove(idx);

                    unsafe {
                        // Перед освобождением проверяем, что данные не были затерты соседними аллокациями
                        let slice = std::slice::from_raw_parts(item.ptr, item.layout.layout.size());
                        assert!(
                            slice.iter().all(|&b| b == item.expected_byte),
                            "Memory corruption detected before dealloc!"
                        );

                        if LOG {
                            println!("{i}: ptr: {:?}, layout:{:?}", item.ptr, item.layout);
                        }

                        ALLOC.dealloc(item.ptr, item.layout);
                    }
                }

                Op::VerifyAndRewrite { index, new_byte } => {
                    if live.is_empty() {
                        continue;
                    }
                    let idx = (index as usize) % live.len();
                    let item = &mut live[idx];
                    let size = item.layout.layout.size();

                    unsafe {
                        let slice = std::slice::from_raw_parts_mut(item.ptr, size);
                        assert!(
                            slice.iter().all(|&b| b == item.expected_byte),
                            "Memory corruption detected during verify!"
                        );
                        slice.fill(new_byte);
                        item.expected_byte = new_byte;
                    }
                }
            }
        }

        // Обязательная очистка в конце итерации, чтобы освободить все страницы (decommit)
        // и вернуть стрим в чистое состояние для следующего прогона.
        for item in live {
            unsafe {
                let slice = std::slice::from_raw_parts(item.ptr, item.layout.layout.size());
                assert!(slice.iter().all(|&b| b == item.expected_byte));
                ALLOC.dealloc(item.ptr, item.layout);
            }
        }

        assert!(ALLOC.is_empty(), "The allocator must be empty");
    });
}
