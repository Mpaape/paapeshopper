FROM python:3.12-slim-bookworm
RUN pip install --no-cache-dir playwright==1.49.1 \
    && playwright install --with-deps chromium
WORKDIR /app
COPY app.py /app/app.py
EXPOSE 3000
CMD ["python", "/app/app.py"]
