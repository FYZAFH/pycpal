use std::str::FromStr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use pyo3::exceptions::{PyRuntimeError, PyValueError};
use pyo3::prelude::*;
use pyo3::types::{
    PyAnyMethods, PyByteArray, PyByteArrayMethods, PyBytes, PyBytesMethods, PyDict, PyDictMethods,
};

fn runtime_err(err: impl std::fmt::Display) -> PyErr {
    PyRuntimeError::new_err(err.to_string())
}

fn value_err(err: impl std::fmt::Display) -> PyErr {
    PyValueError::new_err(err.to_string())
}

fn parse_sample_format(sample_format: &str) -> Result<cpal::SampleFormat, PyErr> {
    match sample_format.to_ascii_lowercase().as_str() {
        "i8" => Ok(cpal::SampleFormat::I8),
        "i16" => Ok(cpal::SampleFormat::I16),
        "i24" => Ok(cpal::SampleFormat::I24),
        "i32" => Ok(cpal::SampleFormat::I32),
        "i64" => Ok(cpal::SampleFormat::I64),
        "u8" => Ok(cpal::SampleFormat::U8),
        "u16" => Ok(cpal::SampleFormat::U16),
        "u24" => Ok(cpal::SampleFormat::U24),
        "u32" => Ok(cpal::SampleFormat::U32),
        "u64" => Ok(cpal::SampleFormat::U64),
        "f32" => Ok(cpal::SampleFormat::F32),
        "f64" => Ok(cpal::SampleFormat::F64),
        other => Err(value_err(format!("unknown sample_format: {other}"))),
    }
}

fn stream_instant_to_secs(instant: cpal::StreamInstant) -> Option<f64> {
    let zero = cpal::StreamInstant::new(0, 0);
    instant.duration_since(&zero).map(|d| d.as_secs_f64())
}

fn supported_buffer_size_to_py(py: Python<'_>, size: &cpal::SupportedBufferSize) -> PyResult<PyObject> {
    let dict = PyDict::new_bound(py);
    match size {
        cpal::SupportedBufferSize::Range { min, max } => {
            dict.set_item("min", *min)?;
            dict.set_item("max", *max)?;
        }
        cpal::SupportedBufferSize::Unknown => {
            dict.set_item("unknown", true)?;
        }
    }
    Ok(dict.into_py(py))
}

fn supported_stream_config_range_to_py(
    py: Python<'_>,
    cfg: &cpal::SupportedStreamConfigRange,
) -> PyResult<PyObject> {
    let dict = PyDict::new_bound(py);
    dict.set_item("channels", cfg.channels())?;
    dict.set_item("min_sample_rate", cfg.min_sample_rate())?;
    dict.set_item("max_sample_rate", cfg.max_sample_rate())?;
    dict.set_item("sample_format", cfg.sample_format().to_string())?;
    dict.set_item("buffer_size", supported_buffer_size_to_py(py, cfg.buffer_size())?)?;
    Ok(dict.into_py(py))
}

fn supported_stream_config_to_py(py: Python<'_>, cfg: &cpal::SupportedStreamConfig) -> PyResult<PyObject> {
    let dict = PyDict::new_bound(py);
    dict.set_item("channels", cfg.channels())?;
    dict.set_item("sample_rate", cfg.sample_rate())?;
    dict.set_item("sample_format", cfg.sample_format().to_string())?;
    dict.set_item("buffer_size", supported_buffer_size_to_py(py, cfg.buffer_size())?)?;
    Ok(dict.into_py(py))
}

fn parse_stream_config(obj: &Bound<'_, PyAny>) -> PyResult<cpal::StreamConfig> {
    let get_u64 = |key: &str| -> PyResult<u64> {
        if let Ok(dict) = obj.downcast::<PyDict>() {
            let value = dict
                .get_item(key)?
                .ok_or_else(|| value_err(format!("missing key '{key}' in config")))?;
            value.extract::<u64>()
        } else if obj.hasattr(key)? {
            obj.getattr(key)?.extract::<u64>()
        } else {
            Err(value_err(format!("missing '{key}' in config")))
        }
    };

    let channels = get_u64("channels")?;
    if channels == 0 || channels > u16::MAX as u64 {
        return Err(value_err("channels must be in 1..=65535"));
    }

    let sample_rate = get_u64("sample_rate")?;
    if sample_rate == 0 || sample_rate > u32::MAX as u64 {
        return Err(value_err("sample_rate must be in 1..=4294967295"));
    }

    let buffer_size_obj = if let Ok(dict) = obj.downcast::<PyDict>() {
        dict.get_item("buffer_size")?
    } else if obj.hasattr("buffer_size")? {
        Some(obj.getattr("buffer_size")?)
    } else {
        None
    };

    let buffer_size = match buffer_size_obj {
        None => cpal::BufferSize::Default,
        Some(v) if v.is_none() => cpal::BufferSize::Default,
        Some(v) => {
            if let Ok(frames) = v.extract::<u64>() {
                if frames == 0 || frames > u32::MAX as u64 {
                    return Err(value_err("buffer_size must be in 1..=4294967295 or None"));
                }
                cpal::BufferSize::Fixed(frames as u32)
            } else if let Ok(dict) = v.downcast::<PyDict>() {
                // Allow passing a SupportedStreamConfig-style buffer size dict, e.g.
                // {"min": 64, "max": 2048} or {"unknown": True}. StreamConfig uses Default here.
                if let Some(fixed) = dict.get_item("fixed")? {
                    let frames = fixed.extract::<u64>()?;
                    if frames == 0 || frames > u32::MAX as u64 {
                        return Err(value_err("buffer_size.fixed must be in 1..=4294967295"));
                    }
                    cpal::BufferSize::Fixed(frames as u32)
                } else {
                    cpal::BufferSize::Default
                }
            } else {
                return Err(value_err(
                    "buffer_size must be an int (fixed frames) or None (default)",
                ));
            }
        }
    };

    Ok(cpal::StreamConfig {
        channels: channels as u16,
        sample_rate: sample_rate as u32,
        buffer_size,
    })
}

fn maybe_sample_format_from_config(
    obj: &Bound<'_, PyAny>,
    explicit: Option<String>,
) -> PyResult<cpal::SampleFormat> {
    if let Some(s) = explicit {
        return parse_sample_format(&s);
    }

    if let Ok(dict) = obj.downcast::<PyDict>() {
        if let Some(v) = dict.get_item("sample_format")? {
            let s = v.extract::<String>()?;
            return parse_sample_format(&s);
        }
    } else if obj.hasattr("sample_format")? {
        let s = obj.getattr("sample_format")?.extract::<String>()?;
        return parse_sample_format(&s);
    }

    Err(value_err(
        "sample_format is required (or provide it in config['sample_format'])",
    ))
}

fn fill_output_equilibrium(data: &mut cpal::Data) {
    match data.sample_format() {
        cpal::SampleFormat::I8 => {
            if let Some(s) = data.as_slice_mut::<i8>() {
                s.fill(<i8 as cpal::Sample>::EQUILIBRIUM);
            }
        }
        cpal::SampleFormat::I16 => {
            if let Some(s) = data.as_slice_mut::<i16>() {
                s.fill(<i16 as cpal::Sample>::EQUILIBRIUM);
            }
        }
        cpal::SampleFormat::I24 => {
            if let Some(s) = data.as_slice_mut::<cpal::I24>() {
                s.fill(<cpal::I24 as cpal::Sample>::EQUILIBRIUM);
            }
        }
        cpal::SampleFormat::I32 => {
            if let Some(s) = data.as_slice_mut::<i32>() {
                s.fill(<i32 as cpal::Sample>::EQUILIBRIUM);
            }
        }
        cpal::SampleFormat::I64 => {
            if let Some(s) = data.as_slice_mut::<i64>() {
                s.fill(<i64 as cpal::Sample>::EQUILIBRIUM);
            }
        }
        cpal::SampleFormat::U8 => {
            if let Some(s) = data.as_slice_mut::<u8>() {
                s.fill(<u8 as cpal::Sample>::EQUILIBRIUM);
            }
        }
        cpal::SampleFormat::U16 => {
            if let Some(s) = data.as_slice_mut::<u16>() {
                s.fill(<u16 as cpal::Sample>::EQUILIBRIUM);
            }
        }
        cpal::SampleFormat::U24 => {
            if let Some(s) = data.as_slice_mut::<cpal::U24>() {
                s.fill(<cpal::U24 as cpal::Sample>::EQUILIBRIUM);
            }
        }
        cpal::SampleFormat::U32 => {
            if let Some(s) = data.as_slice_mut::<u32>() {
                s.fill(<u32 as cpal::Sample>::EQUILIBRIUM);
            }
        }
        cpal::SampleFormat::U64 => {
            if let Some(s) = data.as_slice_mut::<u64>() {
                s.fill(<u64 as cpal::Sample>::EQUILIBRIUM);
            }
        }
        cpal::SampleFormat::F32 => {
            if let Some(s) = data.as_slice_mut::<f32>() {
                s.fill(<f32 as cpal::Sample>::EQUILIBRIUM);
            }
        }
        cpal::SampleFormat::F64 => {
            if let Some(s) = data.as_slice_mut::<f64>() {
                s.fill(<f64 as cpal::Sample>::EQUILIBRIUM);
            }
        }
        _ => {
            data.bytes_mut().fill(0);
        }
    }
}

#[pyfunction]
fn available_hosts() -> Vec<String> {
    cpal::available_hosts()
        .into_iter()
        .map(|h| h.to_string())
        .collect()
}

#[pyfunction]
fn all_hosts() -> Vec<String> {
    cpal::ALL_HOSTS.iter().map(|h| h.to_string()).collect()
}

#[pyfunction]
fn default_host(py: Python<'_>) -> PyResult<Py<Host>> {
    Py::new(py, Host { inner: cpal::default_host() })
}

#[pyfunction]
fn host_from_id(py: Python<'_>, host_id: &str) -> PyResult<Py<Host>> {
    let host_id = cpal::HostId::from_str(host_id).map_err(runtime_err)?;
    let host = cpal::host_from_id(host_id).map_err(runtime_err)?;
    Py::new(py, Host { inner: host })
}

#[pyclass(unsendable)]
struct Host {
    inner: cpal::Host,
}

#[pymethods]
impl Host {
    fn id(&self) -> String {
        self.inner.id().to_string()
    }

    fn devices(&self, py: Python<'_>) -> PyResult<Vec<Py<Device>>> {
        let devices = self.inner.devices().map_err(runtime_err)?;
        devices
            .map(|d| Py::new(py, Device { inner: d }))
            .collect::<PyResult<Vec<_>>>()
    }

    fn input_devices(&self, py: Python<'_>) -> PyResult<Vec<Py<Device>>> {
        let devices = self.inner.input_devices().map_err(runtime_err)?;
        devices
            .map(|d| Py::new(py, Device { inner: d }))
            .collect::<PyResult<Vec<_>>>()
    }

    fn output_devices(&self, py: Python<'_>) -> PyResult<Vec<Py<Device>>> {
        let devices = self.inner.output_devices().map_err(runtime_err)?;
        devices
            .map(|d| Py::new(py, Device { inner: d }))
            .collect::<PyResult<Vec<_>>>()
    }

    fn default_input_device(&self, py: Python<'_>) -> PyResult<Option<Py<Device>>> {
        self.inner
            .default_input_device()
            .map(|d| Py::new(py, Device { inner: d }))
            .transpose()
    }

    fn default_output_device(&self, py: Python<'_>) -> PyResult<Option<Py<Device>>> {
        self.inner
            .default_output_device()
            .map(|d| Py::new(py, Device { inner: d }))
            .transpose()
    }

    fn device_by_id(&self, py: Python<'_>, device_id: &str) -> PyResult<Option<Py<Device>>> {
        let id = cpal::DeviceId::from_str(device_id).map_err(runtime_err)?;
        self.inner
            .device_by_id(&id)
            .map(|d| Py::new(py, Device { inner: d }))
            .transpose()
    }

    fn __repr__(&self) -> String {
        format!("Host(id={:?})", self.id())
    }
}

#[pyclass(unsendable)]
struct Device {
    inner: cpal::Device,
}

#[pymethods]
impl Device {
    fn id(&self) -> PyResult<String> {
        Ok(self.inner.id().map_err(runtime_err)?.to_string())
    }

    fn description(&self, py: Python<'_>) -> PyResult<PyObject> {
        let desc = self.inner.description().map_err(runtime_err)?;
        let dict = PyDict::new_bound(py);
        dict.set_item("name", desc.name())?;
        dict.set_item("manufacturer", desc.manufacturer())?;
        dict.set_item("driver", desc.driver())?;
        dict.set_item("device_type", desc.device_type().to_string())?;
        dict.set_item("interface_type", desc.interface_type().to_string())?;
        dict.set_item("direction", desc.direction().to_string())?;
        dict.set_item("address", desc.address())?;
        dict.set_item("extended", desc.extended().to_vec())?;
        Ok(dict.into_py(py))
    }

    fn supports_input(&self) -> bool {
        self.inner.supports_input()
    }

    fn supports_output(&self) -> bool {
        self.inner.supports_output()
    }

    fn supported_input_configs(&self, py: Python<'_>) -> PyResult<Vec<PyObject>> {
        let iter = self.inner.supported_input_configs().map_err(runtime_err)?;
        iter.map(|c| supported_stream_config_range_to_py(py, &c))
            .collect()
    }

    fn supported_output_configs(&self, py: Python<'_>) -> PyResult<Vec<PyObject>> {
        let iter = self.inner.supported_output_configs().map_err(runtime_err)?;
        iter.map(|c| supported_stream_config_range_to_py(py, &c))
            .collect()
    }

    fn default_input_config(&self, py: Python<'_>) -> PyResult<PyObject> {
        let cfg = self.inner.default_input_config().map_err(runtime_err)?;
        supported_stream_config_to_py(py, &cfg)
    }

    fn default_output_config(&self, py: Python<'_>) -> PyResult<PyObject> {
        let cfg = self.inner.default_output_config().map_err(runtime_err)?;
        supported_stream_config_to_py(py, &cfg)
    }

    #[pyo3(signature = (config, data_callback, error_callback=None, sample_format=None, timeout=None))]
    fn build_input_stream(
        &self,
        py: Python<'_>,
        config: Py<PyAny>,
        data_callback: Py<PyAny>,
        error_callback: Option<Py<PyAny>>,
        sample_format: Option<String>,
        timeout: Option<f64>,
    ) -> PyResult<Py<Stream>> {
        let cfg_obj = config.bind(py);
        let stream_config = parse_stream_config(&cfg_obj)?;
        let sample_format = maybe_sample_format_from_config(&cfg_obj, sample_format)?;
        let channels = stream_config.channels;
        let sample_rate = stream_config.sample_rate;

        let last_callback_error: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
        let last_callback_error_data = Arc::clone(&last_callback_error);
        let last_callback_error_err = Arc::clone(&last_callback_error);

        let data_cb = move |data: &cpal::Data, info: &cpal::InputCallbackInfo| {
            let bytes = data.bytes();
            let sample_count = data.len();
            let channels_usize = channels as usize;
            let frames = if channels_usize > 0 {
                sample_count / channels_usize
            } else {
                0
            };
            let ts = info.timestamp();

            Python::with_gil(|py| {
                let info_dict = PyDict::new_bound(py);
                let ts_dict = PyDict::new_bound(py);
                ts_dict.set_item("callback", stream_instant_to_secs(ts.callback))?;
                ts_dict.set_item("capture", stream_instant_to_secs(ts.capture))?;

                info_dict.set_item("sample_format", sample_format.to_string())?;
                info_dict.set_item("channels", channels)?;
                info_dict.set_item("sample_rate", sample_rate)?;
                info_dict.set_item("samples", sample_count)?;
                info_dict.set_item("frames", frames)?;
                info_dict.set_item("timestamp", ts_dict)?;

                let py_bytes = PyBytes::new_bound(py, bytes);
                let cb = data_callback.bind(py);
                if let Err(e) = cb.call1((py_bytes, info_dict)) {
                    if let Ok(mut g) = last_callback_error_data.lock() {
                        *g = Some(e.to_string());
                    }
                }
                Ok::<(), PyErr>(())
            })
            .ok();
        };

        let err_cb = move |err: cpal::StreamError| {
            Python::with_gil(|py| {
                if let Some(cb) = error_callback.as_ref() {
                    let cb = cb.bind(py);
                    if let Err(e) = cb.call1((err.to_string(),)) {
                        if let Ok(mut g) = last_callback_error_err.lock() {
                            *g = Some(e.to_string());
                        }
                    }
                }
            });
        };

        let timeout = timeout.map(Duration::from_secs_f64);
        let stream = self
            .inner
            .build_input_stream_raw(&stream_config, sample_format, data_cb, err_cb, timeout)
            .map_err(runtime_err)?;

        Py::new(
            py,
            Stream {
                inner: Some(stream),
                last_callback_error,
            },
        )
    }

    #[pyo3(signature = (config, data_callback, error_callback=None, sample_format=None, timeout=None))]
    fn build_output_stream(
        &self,
        py: Python<'_>,
        config: Py<PyAny>,
        data_callback: Py<PyAny>,
        error_callback: Option<Py<PyAny>>,
        sample_format: Option<String>,
        timeout: Option<f64>,
    ) -> PyResult<Py<Stream>> {
        let cfg_obj = config.bind(py);
        let stream_config = parse_stream_config(&cfg_obj)?;
        let sample_format = maybe_sample_format_from_config(&cfg_obj, sample_format)?;
        let channels = stream_config.channels;
        let sample_rate = stream_config.sample_rate;

        let last_callback_error: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
        let last_callback_error_data = Arc::clone(&last_callback_error);
        let last_callback_error_err = Arc::clone(&last_callback_error);

        let data_cb = move |data: &mut cpal::Data, info: &cpal::OutputCallbackInfo| {
            let expected_bytes = data.bytes().len();
            let sample_count = data.len();
            let channels_usize = channels as usize;
            let frames = if channels_usize > 0 {
                sample_count / channels_usize
            } else {
                0
            };
            let ts = info.timestamp();

            Python::with_gil(|py| {
                let info_dict = PyDict::new_bound(py);
                let ts_dict = PyDict::new_bound(py);
                ts_dict.set_item("callback", stream_instant_to_secs(ts.callback))?;
                ts_dict.set_item("playback", stream_instant_to_secs(ts.playback))?;

                info_dict.set_item("sample_format", sample_format.to_string())?;
                info_dict.set_item("channels", channels)?;
                info_dict.set_item("sample_rate", sample_rate)?;
                info_dict.set_item("samples", sample_count)?;
                info_dict.set_item("frames", frames)?;
                info_dict.set_item("expected_bytes", expected_bytes)?;
                info_dict.set_item("timestamp", ts_dict)?;

                let cb = data_callback.bind(py);
                let result = cb.call1((expected_bytes, info_dict));

                fill_output_equilibrium(data);

                match result {
                    Ok(obj) if obj.is_none() => {}
                    Ok(obj) => {
                        if let Ok(b) = obj.downcast::<PyBytes>() {
                            let out = b.as_bytes();
                            let n = out.len().min(expected_bytes);
                            data.bytes_mut()[..n].copy_from_slice(&out[..n]);
                        } else if let Ok(b) = obj.downcast::<PyByteArray>() {
                            // SAFETY: while holding the GIL we only read the slice briefly to copy
                            // into the CPAL output buffer, and we don't invoke any other Python APIs
                            // in between.
                            let out = unsafe { b.as_bytes() };
                            let n = out.len().min(expected_bytes);
                            data.bytes_mut()[..n].copy_from_slice(&out[..n]);
                        } else {
                            if let Ok(mut g) = last_callback_error_data.lock() {
                                *g = Some(
                                    "output callback must return bytes/bytearray (or None for silence)"
                                        .to_string(),
                                );
                            }
                        }
                    }
                    Err(e) => {
                        if let Ok(mut g) = last_callback_error_data.lock() {
                            *g = Some(e.to_string());
                        }
                    }
                }

                Ok::<(), PyErr>(())
            })
            .ok();
        };

        let err_cb = move |err: cpal::StreamError| {
            Python::with_gil(|py| {
                if let Some(cb) = error_callback.as_ref() {
                    let cb = cb.bind(py);
                    if let Err(e) = cb.call1((err.to_string(),)) {
                        if let Ok(mut g) = last_callback_error_err.lock() {
                            *g = Some(e.to_string());
                        }
                    }
                }
            });
        };

        let timeout = timeout.map(Duration::from_secs_f64);
        let stream = self
            .inner
            .build_output_stream_raw(&stream_config, sample_format, data_cb, err_cb, timeout)
            .map_err(runtime_err)?;

        Py::new(
            py,
            Stream {
                inner: Some(stream),
                last_callback_error,
            },
        )
    }

    fn __repr__(&self) -> String {
        match self.inner.id() {
            Ok(id) => format!("Device(id={:?})", id.to_string()),
            Err(_) => "Device(id=<unavailable>)".to_string(),
        }
    }
}

#[pyclass(unsendable)]
struct Stream {
    inner: Option<cpal::Stream>,
    last_callback_error: Arc<Mutex<Option<String>>>,
}

#[pymethods]
impl Stream {
    fn play(&self) -> PyResult<()> {
        let Some(stream) = self.inner.as_ref() else {
            return Err(runtime_err("stream is closed"));
        };
        stream.play().map_err(runtime_err)
    }

    fn pause(&self) -> PyResult<()> {
        let Some(stream) = self.inner.as_ref() else {
            return Err(runtime_err("stream is closed"));
        };
        stream.pause().map_err(runtime_err)
    }

    fn close(&mut self) {
        self.inner.take();
    }

    fn take_last_callback_error(&self) -> Option<String> {
        self.last_callback_error
            .lock()
            .ok()
            .and_then(|mut g| g.take())
    }

    fn __repr__(&self) -> String {
        if self.inner.is_some() {
            "Stream(open)".to_string()
        } else {
            "Stream(closed)".to_string()
        }
    }
}

#[pymodule]
fn _cpal(m: &Bound<'_, PyModule>) -> PyResult<()> {
    m.add_function(wrap_pyfunction!(available_hosts, m)?)?;
    m.add_function(wrap_pyfunction!(all_hosts, m)?)?;
    m.add_function(wrap_pyfunction!(default_host, m)?)?;
    m.add_function(wrap_pyfunction!(host_from_id, m)?)?;
    m.add_class::<Host>()?;
    m.add_class::<Device>()?;
    m.add_class::<Stream>()?;
    Ok(())
}
